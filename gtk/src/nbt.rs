//! NBT codec, standalone files and region files. No GTK.
use flate2::{bufread::GzDecoder, write::GzEncoder, write::ZlibEncoder, Compression, Decompress, FlushDecompress, Status};
use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub type Result<T> = std::result::Result<T, String>;

pub const END: u8 = 0;
pub const BYTE: u8 = 1;
pub const SHORT: u8 = 2;
pub const INT: u8 = 3;
pub const LONG: u8 = 4;
pub const FLOAT: u8 = 5;
pub const DOUBLE: u8 = 6;
pub const BYTE_ARRAY: u8 = 7;
pub const STRING: u8 = 8;
pub const LIST: u8 = 9;
pub const COMPOUND: u8 = 10;
pub const INT_ARRAY: u8 = 11;
pub const LONG_ARRAY: u8 = 12;

/// Same nesting limit as Minecraft.
pub const MAX_DEPTH: usize = 512;
const MAX_SIZE: usize = 256 << 20; // decompressed size (bomb guard)
const MAX_FILE: u64 = 1 << 30;
const MAX_VALUES: usize = 16 << 20; // bounds memory: a tiny list element costs far more in RAM than on disk
const SECTOR: usize = 4096;

/// A string; `Raw` when the bytes are not canonical modified UTF-8 (kept verbatim, read-only).
#[derive(Clone, Debug, PartialEq)]
pub enum Str {
    Text(String),
    Raw(Vec<u8>),
}

/// Floats and arrays keep their big-endian bytes, so NaN payloads survive.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float([u8; 4]),
    Double([u8; 8]),
    ByteArray(Vec<u8>),
    String(Str),
    List(u8, Vec<Value>),
    Compound(Vec<Tag>),
    IntArray(Vec<u8>),
    LongArray(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tag {
    pub name: Str,
    pub value: Value,
}

impl Tag {
    pub fn new(name: &str, value: Value) -> Tag {
        Tag {
            name: Str::Text(name.into()),
            value,
        }
    }
}

impl Value {
    pub fn id(&self) -> u8 {
        match self {
            Value::Byte(_) => BYTE,
            Value::Short(_) => SHORT,
            Value::Int(_) => INT,
            Value::Long(_) => LONG,
            Value::Float(_) => FLOAT,
            Value::Double(_) => DOUBLE,
            Value::ByteArray(_) => BYTE_ARRAY,
            Value::String(_) => STRING,
            Value::List(..) => LIST,
            Value::Compound(_) => COMPOUND,
            Value::IntArray(_) => INT_ARRAY,
            Value::LongArray(_) => LONG_ARRAY,
        }
    }

    pub fn default_for(id: u8) -> Option<Value> {
        Some(match id {
            BYTE => Value::Byte(0),
            SHORT => Value::Short(0),
            INT => Value::Int(0),
            LONG => Value::Long(0),
            FLOAT => Value::Float([0; 4]),
            DOUBLE => Value::Double([0; 8]),
            BYTE_ARRAY => Value::ByteArray(Vec::new()),
            STRING => Value::String(Str::Text(String::new())),
            LIST => Value::List(END, Vec::new()),
            COMPOUND => Value::Compound(Vec::new()),
            INT_ARRAY => Value::IntArray(Vec::new()),
            LONG_ARRAY => Value::LongArray(Vec::new()),
            _ => return None,
        })
    }

    /// Number of elements of an array value.
    pub fn array_len(&self) -> Option<usize> {
        match self {
            Value::ByteArray(b) => Some(b.len()),
            Value::IntArray(b) => Some(b.len() / 4),
            Value::LongArray(b) => Some(b.len() / 8),
            _ => None,
        }
    }

    /// Text form of scalars and of the first `limit` array elements; empty for containers.
    pub fn format(&self, limit: usize) -> String {
        fn join<const N: usize>(b: &[u8], limit: usize, f: fn([u8; N]) -> i64) -> String {
            let items: Vec<String> = b.as_chunks::<N>().0.iter().take(limit).map(|c| f(*c).to_string()).collect();
            items.join(", ")
        }
        match self {
            Value::Byte(v) => v.to_string(),
            Value::Short(v) => v.to_string(),
            Value::Int(v) => v.to_string(),
            Value::Long(v) => v.to_string(),
            // Debug gives the shortest text that parses back, with exponents for huge values
            Value::Float(b) => format!("{:?}", f32::from_be_bytes(*b)),
            Value::Double(b) => format!("{:?}", f64::from_be_bytes(*b)),
            Value::String(Str::Text(s)) => s.clone(),
            Value::String(Str::Raw(b)) => raw_label(b),
            Value::ByteArray(b) => join::<1>(b, limit, |c| i8::from_be_bytes(c).into()),
            Value::IntArray(b) => join::<4>(b, limit, |c| i32::from_be_bytes(c).into()),
            Value::LongArray(b) => join::<8>(b, limit, i64::from_be_bytes),
            Value::List(..) | Value::Compound(_) => String::new(),
        }
    }
}

pub fn raw_label(b: &[u8]) -> String {
    let hex: Vec<String> = b.iter().take(64).map(|x| format!("{x:02x}")).collect();
    format!("⟨no decodificable⟩ {}", hex.join(" "))
}

/// Text to a value of type `id`; fails if it does not fit.
pub fn parse_value(id: u8, text: &str) -> Result<Value> {
    fn num<T: std::str::FromStr>(s: &str) -> Result<T> {
        s.trim().parse().map_err(|_| "Número no válido o fuera de rango".to_string())
    }
    fn float<T: std::str::FromStr + Copy + Into<f64>>(s: &str) -> Result<T> {
        let v: T = num(s)?;
        if v.into().is_infinite() && !s.to_ascii_lowercase().contains("inf") {
            return Err("Valor fuera de rango".into());
        }
        Ok(v)
    }
    fn array<T: std::str::FromStr, const N: usize>(s: &str, f: fn(T) -> [u8; N]) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        for item in s.split(|c: char| c == ',' || c.is_whitespace()).filter(|x| !x.is_empty()) {
            out.extend(f(num::<T>(item)?));
        }
        Ok(out)
    }
    Ok(match id {
        BYTE => Value::Byte(num(text)?),
        SHORT => Value::Short(num(text)?),
        INT => Value::Int(num(text)?),
        LONG => Value::Long(num(text)?),
        FLOAT => Value::Float(float::<f32>(text)?.to_be_bytes()),
        DOUBLE => Value::Double(float::<f64>(text)?.to_be_bytes()),
        BYTE_ARRAY => Value::ByteArray(array(text, i8::to_be_bytes)?),
        INT_ARRAY => Value::IntArray(array(text, i32::to_be_bytes)?),
        LONG_ARRAY => Value::LongArray(array(text, i64::to_be_bytes)?),
        STRING => {
            check_string(text)?;
            Value::String(Str::Text(text.into()))
        }
        _ => return Err("Este tipo no se edita como texto".into()),
    })
}

// Modified UTF-8: UTF-16 units encoded one by one, NUL as C0 80.

fn encode_text(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for u in s.encode_utf16() {
        match u {
            1..=0x7f => out.push(u as u8),
            0 | 0x80..=0x7ff => out.extend([0xc0 | (u >> 6) as u8, 0x80 | (u & 0x3f) as u8]),
            _ => out.extend([
                0xe0 | (u >> 12) as u8,
                0x80 | ((u >> 6) & 0x3f) as u8,
                0x80 | (u & 0x3f) as u8,
            ]),
        }
    }
    out
}

pub fn check_string(s: &str) -> Result<()> {
    if encode_text(s).len() > usize::from(u16::MAX) {
        return Err("La cadena supera 65535 bytes".into());
    }
    Ok(())
}

fn decode_string(raw: &[u8]) -> Str {
    let mut units = Vec::with_capacity(raw.len());
    let mut bytes = raw.iter().map(|&b| u16::from(b));
    while let Some(a) = bytes.next() {
        let mut next = || bytes.next().filter(|b| b & 0xc0 == 0x80).map(|b| b & 0x3f);
        let unit = match a {
            0..=0x7f => Some(a),
            0xc0..=0xdf => next().map(|b| ((a & 0x1f) << 6) | b),
            0xe0..=0xef => next().and_then(|b| next().map(|c| ((a & 0x0f) << 12) | (b << 6) | c)),
            _ => None,
        };
        match unit {
            Some(u) => units.push(u),
            None => return Str::Raw(raw.to_vec()),
        }
    }
    match String::from_utf16(&units) {
        Ok(s) if encode_text(&s) == raw => Str::Text(s),
        _ => Str::Raw(raw.to_vec()),
    }
}

struct Reader<'a> {
    data: &'a [u8],
    values: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.data.len() {
            return Err("Datos NBT truncados o longitud no válida".into());
        }
        let (head, tail) = self.data.split_at(n);
        self.data = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| "Datos NBT truncados".into())
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    fn length(&mut self) -> Result<usize> {
        usize::try_from(i32::from_be_bytes(self.array()?)).map_err(|_| "Longitud negativa".into())
    }

    fn string(&mut self) -> Result<Str> {
        let n = u16::from_be_bytes(self.array()?);
        Ok(decode_string(self.take(n.into())?))
    }

    fn elements(&mut self, width: usize) -> Result<Vec<u8>> {
        let n = self.length()?.checked_mul(width).ok_or("Longitud no válida")?;
        Ok(self.take(n)?.to_vec())
    }

    fn payload(&mut self, id: u8, depth: usize) -> Result<Value> {
        if depth > MAX_DEPTH {
            return Err("NBT anidado demasiado profundo".into());
        }
        self.values += 1;
        if self.values > MAX_VALUES {
            return Err("NBT con demasiadas etiquetas".into());
        }
        Ok(match id {
            BYTE => Value::Byte(i8::from_be_bytes(self.array()?)),
            SHORT => Value::Short(i16::from_be_bytes(self.array()?)),
            INT => Value::Int(i32::from_be_bytes(self.array()?)),
            LONG => Value::Long(i64::from_be_bytes(self.array()?)),
            FLOAT => Value::Float(self.array()?),
            DOUBLE => Value::Double(self.array()?),
            BYTE_ARRAY => Value::ByteArray(self.elements(1)?),
            INT_ARRAY => Value::IntArray(self.elements(4)?),
            LONG_ARRAY => Value::LongArray(self.elements(8)?),
            STRING => Value::String(self.string()?),
            LIST => {
                let element = self.u8()?;
                let n = self.length()?;
                if element > LONG_ARRAY || n > self.data.len() || (element == END && n > 0) {
                    return Err("Lista NBT no válida".into());
                }
                // no with_capacity: n is untrusted
                let mut items = Vec::new();
                for _ in 0..n {
                    items.push(self.payload(element, depth + 1)?);
                }
                Value::List(element, items)
            }
            COMPOUND => {
                let mut tags = Vec::new();
                loop {
                    let child = self.u8()?;
                    if child == END {
                        break Value::Compound(tags);
                    }
                    let name = self.string()?;
                    tags.push(Tag {
                        name,
                        value: self.payload(child, depth + 1)?,
                    });
                }
            }
            _ => return Err(format!("Tipo de etiqueta desconocido: {id}")),
        })
    }
}

pub fn loads(data: &[u8]) -> Result<Tag> {
    let mut r = Reader { data, values: 0 };
    if r.u8()? != COMPOUND {
        return Err("No es un archivo NBT (la raíz no es un compuesto)".into());
    }
    let name = r.string()?;
    let value = r.payload(COMPOUND, 0)?;
    if !r.data.is_empty() {
        return Err("Sobran datos después del NBT".into());
    }
    Ok(Tag { name, value })
}

fn write_length(out: &mut Vec<u8>, n: usize) -> Result<()> {
    out.extend(i32::try_from(n).map_err(|_| "Demasiados elementos")?.to_be_bytes());
    Ok(())
}

fn write_string(out: &mut Vec<u8>, s: &Str) -> Result<()> {
    let encoded;
    let raw = match s {
        Str::Text(s) => {
            encoded = encode_text(s);
            &encoded
        }
        Str::Raw(b) => b,
    };
    out.extend(
        u16::try_from(raw.len())
            .map_err(|_| "La cadena supera 65535 bytes")?
            .to_be_bytes(),
    );
    out.extend(raw);
    Ok(())
}

fn write_payload(out: &mut Vec<u8>, value: &Value) -> Result<()> {
    match value {
        Value::Byte(v) => out.extend(v.to_be_bytes()),
        Value::Short(v) => out.extend(v.to_be_bytes()),
        Value::Int(v) => out.extend(v.to_be_bytes()),
        Value::Long(v) => out.extend(v.to_be_bytes()),
        Value::Float(v) => out.extend(v),
        Value::Double(v) => out.extend(v),
        Value::ByteArray(b) | Value::IntArray(b) | Value::LongArray(b) => {
            write_length(out, value.array_len().unwrap_or(0))?;
            out.extend(b);
        }
        Value::String(s) => write_string(out, s)?,
        Value::List(element, items) => {
            out.push(*element);
            write_length(out, items.len())?;
            for item in items {
                if item.id() != *element {
                    return Err("Lista con tipos mezclados".into());
                }
                write_payload(out, item)?;
            }
        }
        Value::Compound(tags) => {
            for tag in tags {
                out.push(tag.value.id());
                write_string(out, &tag.name)?;
                write_payload(out, &tag.value)?;
            }
            out.push(END);
        }
    }
    Ok(())
}

pub fn dumps(root: &Tag) -> Result<Vec<u8>> {
    let mut out = vec![root.value.id()];
    write_string(&mut out, &root.name)?;
    write_payload(&mut out, &root.value)?;
    Ok(out)
}

// Compression

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Packing {
    Gzip,
    Zlib,
    Raw,
}

impl Packing {
    pub fn label(self) -> &'static str {
        match self {
            Packing::Gzip => "gzip",
            Packing::Zlib => "zlib",
            Packing::Raw => "sin comprimir",
        }
    }

    fn from_region(kind: u8) -> Option<Packing> {
        match kind {
            1 => Some(Packing::Gzip),
            2 => Some(Packing::Zlib),
            3 => Some(Packing::Raw),
            _ => None,
        }
    }
}

const BAD_STREAM: &str = "Datos comprimidos dañados, truncados, demasiado grandes o con basura al final";

pub fn decompress(data: &[u8], packing: Packing) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    match packing {
        Packing::Raw => return Ok(data.to_vec()),
        Packing::Gzip => {
            let mut decoder = GzDecoder::new(data);
            (&mut decoder)
                .take(MAX_SIZE as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|_| BAD_STREAM)?;
            if !decoder.into_inner().is_empty() || out.len() > MAX_SIZE {
                return Err(BAD_STREAM.into());
            }
        }
        Packing::Zlib => {
            // low level API: the Read adapter does not report a truncated stream reliably
            let mut z = Decompress::new(true);
            loop {
                out.reserve(64 << 10);
                let before = (z.total_in(), z.total_out());
                let rest = data.get(before.0 as usize..).ok_or(BAD_STREAM)?;
                let status = z
                    .decompress_vec(rest, &mut out, FlushDecompress::None)
                    .map_err(|_| BAD_STREAM)?;
                if out.len() > MAX_SIZE {
                    return Err(BAD_STREAM.into());
                }
                if status == Status::StreamEnd {
                    break;
                }
                if (z.total_in(), z.total_out()) == before {
                    return Err(BAD_STREAM.into());
                }
            }
            if z.total_in() != data.len() as u64 {
                return Err(BAD_STREAM.into());
            }
        }
    }
    Ok(out)
}

pub fn compress(data: &[u8], packing: Packing) -> Result<Vec<u8>> {
    let run = || -> std::io::Result<Vec<u8>> {
        match packing {
            Packing::Raw => Ok(data.to_vec()),
            Packing::Gzip => {
                let mut e = GzEncoder::new(Vec::new(), Compression::default());
                e.write_all(data)?;
                e.finish()
            }
            Packing::Zlib => {
                let mut e = ZlibEncoder::new(Vec::new(), Compression::default());
                e.write_all(data)?;
                e.finish()
            }
        }
    };
    run().map_err(|e| e.to_string())
}

// Safe file writing

fn io<T>(path: &Path, r: std::io::Result<T>) -> Result<T> {
    r.map_err(|e| format!("{}: {e}", path.display()))
}

pub fn real_path(path: &Path) -> PathBuf {
    if let Ok(p) = fs::canonicalize(path) {
        return p;
    }
    match (path.parent().and_then(|d| fs::canonicalize(d).ok()), path.file_name()) {
        (Some(dir), Some(name)) => dir.join(name),
        _ => path.to_path_buf(),
    }
}

/// Unique temp file beside the target, fsync, rename. Follows symlinks and keeps the file mode.
pub fn atomic_write(path: &Path, data: &[u8], mode: Option<u32>) -> Result<()> {
    let path = real_path(path);
    let mode = mode
        .or_else(|| fs::metadata(&path).ok().map(|m| m.mode() & 0o7777))
        .unwrap_or(0o644);
    let dir = path.parent().ok_or("Ruta sin carpeta")?;
    let name: String = path
        .file_name()
        .ok_or("Ruta sin nombre")?
        .to_string_lossy()
        .chars()
        .take(50)
        .collect();
    let mut attempt = 0u32;
    let (tmp, mut file) = loop {
        let tmp = dir.join(format!(".{name}.{}.{attempt}.tmp", std::process::id()));
        match fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == ErrorKind::AlreadyExists && attempt < 1000 => attempt += 1,
            Err(e) => return io(&tmp, Err(e)),
        }
    };
    let mut run = || -> std::io::Result<()> {
        file.write_all(data)?;
        if let Err(e) = file.set_permissions(fs::Permissions::from_mode(mode)) {
            // NTFS and similar mounts refuse chmod; fine if the mode already matches
            if file.metadata()?.mode() & 0o7777 != mode {
                return Err(e);
            }
        }
        file.sync_all()?;
        fs::rename(&tmp, &path)
    };
    if let Err(e) = run() {
        let _ = fs::remove_file(&tmp);
        return io(&path, Err(e));
    }
    // the rename already happened, so a filesystem that cannot sync directories is not a failed save
    let _ = fs::File::open(dir).and_then(|d| d.sync_all());
    Ok(())
}

static BACKED_UP: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// Copy to `<path>.bak` once per session, so it keeps the pre-session original.
fn backup(path: &Path) -> Result<()> {
    let path = real_path(path);
    let mut done = BACKED_UP.lock().unwrap_or_else(|e| e.into_inner());
    if done.contains(&path) || !path.exists() {
        return Ok(());
    }
    let data = read_file(&path)?;
    let mode = io(&path, fs::metadata(&path))?.mode() & 0o7777;
    let mut target = path.clone().into_os_string();
    target.push(".bak");
    atomic_write(Path::new(&target), &data, Some(mode))?;
    done.insert(path);
    Ok(())
}

type Signature = (u64, u64, u64, i64, i64);

fn signature(path: &Path) -> Result<Signature> {
    let m = io(path, fs::metadata(path))?;
    Ok((m.dev(), m.ino(), m.size(), m.mtime(), m.mtime_nsec()))
}

fn read_file(path: &Path) -> Result<Vec<u8>> {
    let meta = io(path, fs::metadata(path))?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err(format!("{}: no es un archivo normal o es demasiado grande", path.display()));
    }
    let mut data = Vec::new();
    io(path, io(path, fs::File::open(path))?.take(MAX_FILE).read_to_end(&mut data))?;
    Ok(data)
}

fn check_unchanged(path: &Path, expected: Signature) -> Result<()> {
    if signature(path)? != expected {
        return Err(
            "El archivo cambió en disco desde que se abrió (¿Minecraft abierto?). Vuelve a abrirlo antes de guardar.".into(),
        );
    }
    Ok(())
}

pub struct NbtFile {
    pub path: PathBuf,
    pub packing: Packing,
    pub root: Tag,
    pub dirty: bool,
    signature: Signature,
}

impl NbtFile {
    pub fn open(path: &Path) -> Result<NbtFile> {
        let path = real_path(path);
        let signature = signature(&path)?;
        let data = read_file(&path)?;
        let packing = match data.as_slice() {
            [0x1f, 0x8b, ..] => Packing::Gzip,
            [0x78, ..] => Packing::Zlib,
            _ => Packing::Raw,
        };
        let root = loads(&decompress(&data, packing)?)?;
        Ok(NbtFile {
            path,
            packing,
            root,
            dirty: false,
            signature,
        })
    }

    pub fn save(&mut self) -> Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let data = compress(&dumps(&self.root)?, self.packing)?;
        check_unchanged(&self.path, self.signature)?;
        backup(&self.path)?;
        atomic_write(&self.path, &data, None)?;
        self.dirty = false;
        self.signature = signature(&self.path)?;
        Ok(())
    }
}

pub struct Chunk {
    pub x: u32,
    pub z: u32,
    slot: usize,
    offset: u32,
    /// Length prefix, compression byte and data, exactly as stored; None if the entry is corrupt.
    pub record: Option<Vec<u8>>,
    pub root: Option<Tag>,
    pub dirty: bool,
}

impl Chunk {
    pub fn compression(&self) -> u8 {
        self.record.as_ref().and_then(|r| r.get(4)).map_or(0, |b| b & 0x7f)
    }

    pub fn external(&self) -> bool {
        self.record.as_ref().and_then(|r| r.get(4)).is_some_and(|b| b & 0x80 != 0)
    }
}

pub struct Region {
    pub path: PathBuf,
    folder: PathBuf, // .mcc files live beside the opened name
    rx: i32,
    rz: i32,
    pub chunks: Vec<Chunk>,
    pub corrupt: usize,
    timestamps: Vec<u8>,
    signature: Signature,
}

/// `r.X.Z.mca` / `r.X.Z.mcr`
pub fn region_coords(name: &str) -> Option<(i32, i32)> {
    fn number(s: &str) -> Option<i32> {
        if s.starts_with('+') {
            return None;
        }
        s.parse().ok()
    }
    match name.split('.').collect::<Vec<_>>()[..] {
        ["r", x, z, "mca" | "mcr"] => Some((number(x)?, number(z)?)),
        _ => None,
    }
}

pub fn is_data_file(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, e)| ["dat", "nbt", "schematic", "dat_mcr", "dat_old", "bpt", "rc"].contains(&e))
}

fn be32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

impl Region {
    // shortcut: the whole region is held in memory; switch to seek/read if whole worlds get too heavy.
    pub fn open(path: &Path) -> Result<Region> {
        let (rx, rz) = path
            .file_name()
            .and_then(|n| region_coords(&n.to_string_lossy()))
            .ok_or("Nombre de región no válido")?;
        let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let path = real_path(path);
        let signature = signature(&path)?;
        let data = read_file(&path)?;
        if !data.is_empty() && data.len() < 2 * SECTOR {
            return Err("Cabecera de región truncada".into());
        }
        let mut chunks = Vec::new();
        for slot in 0..1024usize {
            let Some(location) = be32(&data, slot * 4).filter(|&l| l != 0) else {
                continue;
            };
            let (offset, count) = (location >> 8, (location & 0xff) as usize);
            let record = (|| {
                if offset < 2 || count == 0 {
                    return None;
                }
                let start = (offset as usize).checked_mul(SECTOR)?;
                let length = be32(&data, start)? as usize;
                if length == 0 || length > count * SECTOR - 4 {
                    return None;
                }
                data.get(start..start.checked_add(4 + length)?).map(<[u8]>::to_vec)
            })();
            chunks.push(Chunk {
                x: slot as u32 % 32,
                z: slot as u32 / 32,
                slot,
                offset,
                record,
                root: None,
                dirty: false,
            });
        }
        let corrupt = chunks.iter().filter(|c| c.record.is_none()).count();
        let timestamps = data.get(SECTOR..2 * SECTOR).map_or_else(|| vec![0; SECTOR], <[u8]>::to_vec);
        Ok(Region {
            path,
            folder,
            rx,
            rz,
            chunks,
            corrupt,
            timestamps,
            signature,
        })
    }

    pub fn dirty(&self) -> bool {
        self.chunks.iter().any(|c| c.dirty)
    }

    pub fn world_coords(&self, i: usize) -> (i64, i64) {
        self.chunks.get(i).map_or((0, 0), |c| {
            (
                i64::from(self.rx) * 32 + i64::from(c.x),
                i64::from(self.rz) * 32 + i64::from(c.z),
            )
        })
    }

    fn mcc_path(&self, i: usize) -> PathBuf {
        let (x, z) = self.world_coords(i);
        self.folder.join(format!("c.{x}.{z}.mcc"))
    }

    /// Decoded root of chunk `i`, reading it on first use.
    pub fn load(&mut self, i: usize) -> Result<&mut Tag> {
        let chunk = self.chunks.get(i).ok_or("Chunk inexistente")?;
        if chunk.root.is_none() {
            let record = chunk.record.as_ref().ok_or("Entrada de chunk dañada")?;
            let kind = chunk.compression();
            let packing = Packing::from_region(kind)
                .ok_or_else(|| format!("Compresión {kind} no admitida (solo lectura, se conserva tal cual)"))?;
            let external;
            let data = if chunk.external() {
                external = read_file(&self.mcc_path(i))?;
                &external[..]
            } else {
                record.get(5..).unwrap_or_default()
            };
            let root = loads(&decompress(data, packing)?)?;
            self.chunks[i].root = Some(root);
        }
        self.chunks[i].root.as_mut().ok_or_else(|| "Chunk sin datos".into())
    }

    pub fn save(&mut self) -> Result<()> {
        if !self.dirty() {
            return Ok(());
        }
        if self.corrupt > 0 {
            return Err(format!(
                "La región tiene {} entradas de chunk dañadas; no se guarda para no perderlas.",
                self.corrupt
            ));
        }
        let mut order: Vec<usize> = (0..self.chunks.len()).collect();
        order.sort_by_key(|&i| self.chunks[i].offset);
        let mut locations = vec![0u8; SECTOR];
        let mut body = Vec::new();
        let mut external = Vec::new(); // (path, data)
        let mut records = Vec::new(); // (chunk, new record)
        for i in order {
            let chunk = &self.chunks[i];
            let fresh = if chunk.dirty {
                let kind = chunk.compression();
                let packing = Packing::from_region(kind).ok_or("Compresión no admitida")?;
                let data = compress(&dumps(chunk.root.as_ref().ok_or("Chunk sin datos")?)?, packing)?;
                let mut record = Vec::new();
                if (data.len() + 5).div_ceil(SECTOR) >= 256 {
                    record.extend(1u32.to_be_bytes());
                    record.push(kind | 0x80);
                    external.push((self.mcc_path(i), data));
                } else {
                    record.extend((data.len() as u32 + 1).to_be_bytes());
                    record.push(kind);
                    record.extend(data);
                }
                Some(record)
            } else {
                None
            };
            let record = fresh.as_ref().or(chunk.record.as_ref()).ok_or("Entrada de chunk dañada")?;
            let count = record.len().div_ceil(SECTOR);
            let offset = 2 + body.len() / SECTOR;
            if offset >= 1 << 24 || count > 255 {
                return Err("La región es demasiado grande".into());
            }
            locations[chunk.slot * 4..chunk.slot * 4 + 4].copy_from_slice(&((offset as u32) << 8 | count as u32).to_be_bytes());
            body.extend_from_slice(record);
            body.resize(body.len() + count * SECTOR - record.len(), 0);
            if let Some(record) = fresh {
                records.push((i, record));
            }
        }
        check_unchanged(&self.path, self.signature)?;
        backup(&self.path)?;
        for (path, _) in &external {
            backup(path)?;
        }
        for (path, data) in &external {
            atomic_write(path, data, None)?;
        }
        let mut out = locations;
        out.extend_from_slice(&self.timestamps);
        out.extend(body);
        atomic_write(&self.path, &out, None)?;
        for (i, record) in records {
            self.chunks[i].record = Some(record);
            self.chunks[i].dirty = false;
        }
        self.signature = signature(&self.path)?;
        Ok(())
    }
}

pub enum Document {
    File(NbtFile),
    Region(Region),
}

impl Document {
    pub fn open(path: &Path) -> Result<Document> {
        let region = path
            .file_name()
            .is_some_and(|n| region_coords(&n.to_string_lossy()).is_some());
        Ok(if region {
            Document::Region(Region::open(path)?)
        } else {
            Document::File(NbtFile::open(path)?)
        })
    }

    pub fn dirty(&self) -> bool {
        match self {
            Document::File(f) => f.dirty,
            Document::Region(r) => r.dirty(),
        }
    }

    pub fn path(&self) -> &Path {
        match self {
            Document::File(f) => &f.path,
            Document::Region(r) => &r.path,
        }
    }

    pub fn save(&mut self) -> Result<()> {
        match self {
            Document::File(f) => f.save(),
            Document::Region(r) => r.save(),
        }
    }
}

/// Subfolders and supported files as (path, is_dir); folders first.
pub fn list_directory(path: &Path) -> Result<Vec<(PathBuf, bool)>> {
    let mut found = Vec::new();
    for entry in io(path, fs::read_dir(path))? {
        let entry = io(path, entry)?;
        let Ok(meta) = fs::metadata(entry.path()) else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if meta.is_dir() || (meta.is_file() && (is_data_file(&name) || region_coords(&name).is_some())) {
            found.push((entry.path(), meta.is_dir()));
        }
    }
    found.sort_by_cached_key(|(p, dir)| (!dir, p.file_name().map(|n| n.to_string_lossy().to_lowercase())));
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("nbtgtk-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
        fn join(&self, n: &str) -> PathBuf {
            self.0.join(n)
        }
        fn names(&self) -> Vec<String> {
            let mut v: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        }
        fn assert_no_temp(&self) {
            assert!(self.names().iter().all(|n| !n.ends_with(".tmp")), "{:?}", self.names());
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn noise(n: usize) -> Vec<u8> {
        let mut x = 0x2545f4914f6cdd1du64;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 32) as u8
            })
            .collect()
    }

    pub fn sample() -> Tag {
        let inner = vec![
            Tag::new("s", Value::String(Str::Text("a\0b \u{1F600} ñ".into()))),
            Tag::new("dup", Value::Int(1)),
            Tag::new("dup", Value::Int(2)),
        ];
        Tag::new(
            "root",
            Value::Compound(vec![
                Tag::new("b", Value::Byte(-128)),
                Tag::new("sh", Value::Short(32767)),
                Tag::new("i", Value::Int(-5)),
                Tag::new("l", Value::Long(i64::MAX)),
                Tag::new("f", Value::Float([0x7f, 0xc0, 0x01, 0x23])),
                Tag::new("d", Value::Double([0x7f, 0xf0, 0, 0, 0, 0, 0x0a, 0xbc])),
                Tag::new("ba", Value::ByteArray(vec![1, 255])),
                Tag::new("ia", Value::IntArray(vec![0, 0, 0, 1, 255, 255, 255, 255])),
                Tag::new("la", Value::LongArray(vec![255; 8])),
                Tag::new("empty", Value::List(INT, vec![])),
                Tag::new("emptyend", Value::List(END, vec![])),
                Tag::new(
                    "comps",
                    Value::List(COMPOUND, vec![Value::Compound(inner.clone()), Value::Compound(vec![])]),
                ),
                Tag::new("lists", Value::List(LIST, vec![Value::List(BYTE, vec![Value::Byte(1)])])),
                Tag {
                    name: Str::Text("bad".into()),
                    value: Value::String(Str::Raw(vec![0xff, 0])),
                },
                Tag::new("c", Value::Compound(inner)),
            ]),
        )
    }

    fn tags(t: &mut Tag) -> &mut Vec<Tag> {
        match &mut t.value {
            Value::Compound(v) => v,
            _ => panic!("not a compound"),
        }
    }

    #[test]
    fn round_trip() {
        let data = dumps(&sample()).unwrap();
        let loaded = loads(&data).unwrap();
        assert_eq!(loaded, sample());
        assert_eq!(dumps(&loaded).unwrap(), data);
    }

    #[test]
    fn modified_utf8() {
        let encoded = [0xc0, 0x80, 0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80];
        assert_eq!(encode_text("\0\u{1F600}"), encoded);
        assert_eq!(decode_string(&encoded), Str::Text("\0\u{1F600}".into()));
        for raw in [&b"\0"[..], "\u{1F600}".as_bytes(), b"\xed\xa0\x80", b"\xc1\x81", b"\xc3"] {
            assert_eq!(decode_string(raw), Str::Raw(raw.to_vec()));
        }
    }

    #[test]
    fn values() {
        let long = "a".repeat(65536);
        for (t, bad) in [
            (BYTE, "128"),
            (SHORT, "-32769"),
            (INT, "1.5"),
            (LONG, "9223372036854775808"),
            (FLOAT, "1e39"),
            (DOUBLE, "x"),
            (BYTE_ARRAY, "1, 200"),
            (STRING, long.as_str()),
        ] {
            assert!(parse_value(t, bad).is_err(), "{t} {bad:.20}");
        }
        assert_eq!(Value::Float(0.1f32.to_be_bytes()).format(0), "0.1");
        assert_eq!(parse_value(FLOAT, "inf").unwrap(), Value::Float(f32::INFINITY.to_be_bytes()));
        let array = parse_value(INT_ARRAY, "1, -1").unwrap();
        assert_eq!(array.format(10), "1, -1");
        assert_eq!(region_coords("r.-1.2.mca"), Some((-1, 2)));
        assert_eq!(region_coords("r2.0.0.mca"), None);
    }

    #[test]
    fn save_preserves_compression() {
        let dir = Dir::new("files");
        let payload = dumps(&sample()).unwrap();
        for packing in [Packing::Gzip, Packing::Zlib, Packing::Raw] {
            let path = dir.join(&format!("{packing:?}.dat"));
            let link = dir.join(&format!("{packing:?}-link.dat"));
            let original = compress(&payload, packing).unwrap();
            fs::write(&path, &original).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            let mode = fs::metadata(&path).unwrap().mode();
            std::os::unix::fs::symlink(&path, &link).unwrap();
            let mut doc = NbtFile::open(&link).unwrap();
            let bak = dir.join(&format!("{packing:?}.dat.bak"));
            doc.save().unwrap(); // clean: nothing happens
            assert!(!bak.exists());
            for _ in 0..2 {
                doc.dirty = true;
                doc.save().unwrap();
            }
            assert_eq!(doc.packing, packing);
            assert_eq!(decompress(&fs::read(&path).unwrap(), packing).unwrap(), payload);
            assert_eq!(fs::read(&bak).unwrap(), original);
            assert_eq!(fs::metadata(&path).unwrap().mode(), mode);
            assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        }
        dir.assert_no_temp();
    }

    #[test]
    fn bad_input() {
        let dir = Dir::new("bad");
        let good = dumps(&sample()).unwrap();
        let gz = compress(&good, Packing::Gzip).unwrap();
        let z = compress(&good, Packing::Zlib).unwrap();
        let cases = [
            vec![],
            b"hello".to_vec(),
            good[..good.len() - 3].to_vec(),
            [&good[..], b"x"].concat(),
            gz[..gz.len() - 4].to_vec(),
            [&gz[..], b"junk"].concat(),
            gz[..20].to_vec(),
            z[..z.len() - 4].to_vec(),
            [&z[..], b"junk"].concat(),
            b"\x0a\0\0\x0d\0\0\0".to_vec(),                     // unknown id
            b"\x0a\0\0\x09\0\0\x00\x00\0\0\x01\0".to_vec(),     // non-empty END list
            b"\x0a\0\0\x09\0\0\x01\x7f\xff\xff\xff\0".to_vec(), // huge list
            b"\x0a\0\0\x0c\0\0\x7f\xff\xff\xff\0".to_vec(),     // huge array
            b"\x0a\0\0\x07\0\0\xff\xff\xff\xff\0".to_vec(),     // negative length
            b"\x08\0\0\0\0".to_vec(),                           // root not a compound
            b"\x0a\0\0".repeat(5000),                           // too deep
        ];
        let path = dir.join("bad.dat");
        for data in cases {
            fs::write(&path, &data).unwrap();
            assert!(NbtFile::open(&path).is_err(), "{:?}", &data[..data.len().min(20)]);
        }
        assert_eq!(dir.names(), ["bad.dat"]);
    }

    #[test]
    fn changed_on_disk_refused() {
        let dir = Dir::new("changed");
        let path = dir.join("a.dat");
        fs::write(&path, dumps(&sample()).unwrap()).unwrap();
        let mut doc = NbtFile::open(&path).unwrap();
        fs::write(&path, b"other").unwrap();
        doc.dirty = true;
        assert!(doc.save().is_err());
        assert!(doc.dirty);
        assert_eq!(dir.names(), ["a.dat"]);
    }

    fn make_region(path: &Path, entries: &[(usize, u8, Vec<u8>)]) {
        let (mut locations, mut stamps, mut body) = (vec![0u8; SECTOR], vec![0u8; SECTOR], Vec::new());
        for (slot, kind, data) in entries {
            let mut record = (data.len() as u32 + 1).to_be_bytes().to_vec();
            record.push(*kind);
            record.extend(data);
            let count = record.len().div_ceil(SECTOR);
            locations[slot * 4..slot * 4 + 4].copy_from_slice(&(((2 + body.len() / SECTOR) << 8 | count) as u32).to_be_bytes());
            stamps[slot * 4..slot * 4 + 4].copy_from_slice(&(1000 + *slot as u32).to_be_bytes());
            record.resize(count * SECTOR, 0);
            body.extend(record);
        }
        fs::write(path, [locations, stamps, body].concat()).unwrap();
    }

    #[test]
    fn region_save() {
        let dir = Dir::new("region");
        let payload = dumps(&sample()).unwrap();
        let path = dir.join("r.-1.2.mca");
        let mcc = dir.join("c.-31.64.mcc"); // slot 1
        let zipped = compress(&payload, Packing::Zlib).unwrap();
        fs::write(&mcc, &zipped).unwrap();
        make_region(
            &path,
            &[
                (0, 2, zipped.clone()),
                (1, 0x82, vec![]),
                (2, 1, compress(&payload, Packing::Gzip).unwrap()),
                (3, 4, b"lz4 stuff".to_vec()),
                (40, 3, payload.clone()),
            ],
        );
        let original = fs::read(&path).unwrap();
        let mut region = Region::open(&path).unwrap();
        let before: Vec<_> = region.chunks.iter().map(|c| c.record.clone()).collect();
        assert_eq!(dumps(region.load(1).unwrap()).unwrap(), payload);
        assert!(region.load(3).is_err());
        // incompressible 2 MiB forces chunk 40 (stored uncompressed) out to a .mcc
        tags(region.load(4).unwrap()).push(Tag::new("big", Value::ByteArray(noise(2 << 20))));
        region.chunks[4].dirty = true;
        tags(region.load(2).unwrap()).push(Tag::new("new", Value::Int(7)));
        region.chunks[2].dirty = true;
        region.save().unwrap();
        assert_eq!(fs::read(dir.join("r.-1.2.mca.bak")).unwrap(), original);
        assert_eq!(fs::read(&path).unwrap().len() % SECTOR, 0);
        let mut after = Region::open(&path).unwrap();
        for i in [0, 1, 3] {
            assert_eq!(after.chunks[i].record, before[i]);
        }
        assert_eq!(after.timestamps, original[SECTOR..2 * SECTOR]);
        assert_eq!(fs::read(&mcc).unwrap(), zipped);
        assert_eq!(after.chunks[2].compression(), 1);
        assert_eq!(tags(after.load(2).unwrap()).last().unwrap().value, Value::Int(7));
        assert!(after.chunks[4].external());
        assert_eq!(after.chunks[4].compression(), 3);
        assert_eq!(after.load(4).unwrap(), region.load(4).unwrap());
        assert!(dir.join("c.-24.65.mcc").exists());
        // rewriting an existing external chunk backs the .mcc up
        tags(after.load(1).unwrap()).push(Tag::new("big", Value::ByteArray(noise(3 << 20))));
        after.chunks[1].dirty = true;
        after.save().unwrap();
        assert_eq!(fs::read(dir.join("c.-31.64.mcc.bak")).unwrap(), zipped);
        assert!(after.chunks[1].external());
        dir.assert_no_temp();
    }

    #[test]
    fn corrupt_region_refuses_save() {
        let dir = Dir::new("corrupt");
        let path = dir.join("r.0.0.mca");
        make_region(&path, &[(0, 2, compress(&dumps(&sample()).unwrap(), Packing::Zlib).unwrap())]);
        let mut data = fs::read(&path).unwrap();
        data[4..8].copy_from_slice(&(999u32 << 8 | 1).to_be_bytes());
        fs::write(&path, &data).unwrap();
        let mut region = Region::open(&path).unwrap();
        assert_eq!(region.corrupt, 1);
        region.load(0).unwrap();
        region.chunks[0].dirty = true;
        assert!(region.save().is_err());
        assert_eq!(fs::read(&path).unwrap(), data);
        assert_eq!(dir.names(), ["r.0.0.mca"]);
        fs::write(&path, b"short").unwrap();
        assert!(Region::open(&path).is_err());
    }
}
