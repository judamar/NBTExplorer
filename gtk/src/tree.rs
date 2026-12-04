//! Tree nodes over the open documents, and the edit operations on them.
use crate::nbt::{self, Document, Result, Str, Tag, Value};
use gtk::{gio, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Dir,
    File,
    Region,
    Chunk,
    Tag(u8),
}

pub struct Node {
    pub kind: Kind,
    pub parent: Weak<Node>,
    /// Folder, file or region path (chunks carry their region's); empty for tags.
    pub path: PathBuf,
    /// Position inside the parent tag, or chunk number inside the region.
    pub index: Cell<usize>,
    pub store: Option<gio::ListStore>,
    pub loaded: Cell<bool>,
    pub dirty: Cell<bool>,
    pub error: RefCell<Option<String>>,
}

impl Node {
    pub fn new(kind: Kind, parent: Weak<Node>, path: PathBuf, index: usize) -> Rc<Node> {
        let leaf = matches!(kind, Kind::Tag(t) if t != nbt::LIST && t != nbt::COMPOUND);
        Rc::new(Node {
            kind,
            parent,
            path,
            index: Cell::new(index),
            store: (!leaf).then(gio::ListStore::new::<glib::BoxedAnyObject>),
            loaded: Cell::new(false),
            dirty: Cell::new(false),
            error: RefCell::new(None),
        })
    }

    pub fn from_object(object: &glib::Object) -> Option<Rc<Node>> {
        object
            .downcast_ref::<glib::BoxedAnyObject>()
            .map(|b| b.borrow::<Rc<Node>>().clone())
    }

    pub fn children(&self) -> Vec<Rc<Node>> {
        self.store.as_ref().map_or_else(Vec::new, nodes)
    }

    /// The file or chunk node whose document holds this node.
    pub fn owner(self: &Rc<Node>) -> Option<Rc<Node>> {
        match self.kind {
            Kind::Tag(_) => self.parent.upgrade()?.owner(),
            Kind::File | Kind::Chunk => Some(self.clone()),
            _ => None,
        }
    }

    pub fn depth_in_document(&self) -> usize {
        match self.kind {
            Kind::Tag(_) => 1 + self.parent.upgrade().map_or(0, |p| p.depth_in_document()),
            _ => 0,
        }
    }

    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or(self.path.as_os_str())
            .to_string_lossy()
            .into_owned()
    }
}

pub fn nodes(store: &gio::ListStore) -> Vec<Rc<Node>> {
    (0..store.n_items())
        .filter_map(|i| store.item(i))
        .filter_map(|o| Node::from_object(&o))
        .collect()
}

pub fn objects(nodes: &[Rc<Node>]) -> Vec<glib::BoxedAnyObject> {
    nodes.iter().map(|n| glib::BoxedAnyObject::new(n.clone())).collect()
}

pub fn printable(s: &str) -> String {
    s.replace('\0', "␀")
}

pub fn show(s: &Str) -> String {
    match s {
        Str::Text(s) => printable(s),
        Str::Raw(b) => nbt::raw_label(b),
    }
}

fn count(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

const GONE: &str = "La etiqueta ya no existe";

/// Open documents keyed by real path, so one file is never loaded twice.
#[derive(Default)]
pub struct Docs(pub HashMap<PathBuf, Document>);

impl Docs {
    pub fn get(&mut self, path: &Path) -> Result<&mut Document> {
        use std::collections::hash_map::Entry;
        Ok(match self.0.entry(nbt::real_path(path)) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => e.insert(Document::open(path)?),
        })
    }

    pub fn dirty(&self) -> bool {
        self.0.values().any(Document::dirty)
    }

    /// The tag value behind a file, chunk or tag node.
    pub fn value(&mut self, node: &Node) -> Result<&mut Value> {
        match node.kind {
            Kind::File => match self.get(&node.path)? {
                Document::File(f) => Ok(&mut f.root.value),
                Document::Region(_) => Err("No es un archivo NBT".into()),
            },
            Kind::Chunk => match self.get(&node.path)? {
                Document::Region(r) => Ok(&mut r.load(node.index.get())?.value),
                Document::File(_) => Err("No es una región".into()),
            },
            Kind::Tag(_) => {
                let parent = node.parent.upgrade().ok_or(GONE)?;
                match self.value(&parent)? {
                    Value::Compound(tags) => tags.get_mut(node.index.get()).map(|t| &mut t.value),
                    Value::List(_, items) => items.get_mut(node.index.get()),
                    _ => None,
                }
                .ok_or_else(|| GONE.into())
            }
            _ => Err("Este elemento no contiene datos NBT".into()),
        }
    }

    pub fn name(&mut self, node: &Node) -> String {
        match node.kind {
            Kind::Dir | Kind::File | Kind::Region => node.file_name(),
            Kind::Chunk => match self.get(&node.path) {
                Ok(Document::Region(r)) => {
                    let i = node.index.get();
                    let (wx, wz) = r.world_coords(i);
                    r.chunks
                        .get(i)
                        .map_or_else(String::new, |c| format!("Chunk [{}, {}]  (mundo {wx}, {wz})", c.x, c.z))
                }
                _ => "Chunk".into(),
            },
            Kind::Tag(_) => match node.parent.upgrade().map(|p| self.value(&p)) {
                Some(Ok(Value::Compound(tags))) => tags.get(node.index.get()).map_or_else(String::new, |t| show(&t.name)),
                _ => format!("[{}]", node.index.get()),
            },
        }
    }

    /// Create the child nodes of `node` (the caller puts them in its store).
    pub fn child_nodes(&mut self, node: &Rc<Node>) -> Result<Vec<Rc<Node>>> {
        let parent = Rc::downgrade(node);
        Ok(match node.kind {
            Kind::Dir => nbt::list_directory(&node.path)?
                .into_iter()
                .map(|(path, dir)| {
                    let region = path
                        .file_name()
                        .is_some_and(|n| nbt::region_coords(&n.to_string_lossy()).is_some());
                    let kind = if dir {
                        Kind::Dir
                    } else if region {
                        Kind::Region
                    } else {
                        Kind::File
                    };
                    Node::new(kind, parent.clone(), path, 0)
                })
                .collect(),
            Kind::Region => match self.get(&node.path)? {
                Document::Region(r) => (0..r.chunks.len())
                    .map(|i| Node::new(Kind::Chunk, parent.clone(), node.path.clone(), i))
                    .collect(),
                Document::File(_) => return Err("No es una región".into()),
            },
            _ => {
                let ids: Vec<u8> = match self.value(node)? {
                    Value::Compound(tags) => tags.iter().map(|t| t.value.id()).collect(),
                    Value::List(_, items) => items.iter().map(Value::id).collect(),
                    _ => Vec::new(),
                };
                ids.into_iter()
                    .enumerate()
                    .map(|(i, t)| Node::new(Kind::Tag(t), parent.clone(), PathBuf::new(), i))
                    .collect()
            }
        })
    }

    pub fn summary(&mut self, node: &Node) -> String {
        if let Some(e) = node.error.borrow().as_ref() {
            return format!("Error: {e}");
        }
        let loaded = node.loaded.get();
        match node.kind {
            Kind::Dir if loaded => return count(node.children().len(), "elemento"),
            Kind::Dir => return String::new(),
            Kind::Region | Kind::File if !loaded => return String::new(),
            Kind::Region => {
                return match self.get(&node.path) {
                    Ok(Document::Region(r)) if r.corrupt > 0 => {
                        format!("{} chunks, {} dañados (no se puede guardar)", r.chunks.len(), r.corrupt)
                    }
                    Ok(Document::Region(r)) => count(r.chunks.len(), "chunk"),
                    _ => String::new(),
                }
            }
            Kind::Chunk => {
                if let Ok(Document::Region(r)) = self.get(&node.path) {
                    let Some(c) = r.chunks.get(node.index.get()) else {
                        return String::new();
                    };
                    let extra = if c.external() { " · externo (.mcc)" } else { "" };
                    if c.record.is_none() {
                        return "Entrada de chunk dañada".into();
                    }
                    return match &c.root {
                        Some(Tag {
                            value: Value::Compound(t),
                            ..
                        }) => format!("{}{extra}", count(t.len(), "etiqueta")),
                        _ => format!("compresión {}{extra}", c.compression()),
                    };
                }
            }
            _ => {}
        }
        let packing = match (node.kind, self.get(&node.path)) {
            (Kind::File, Ok(Document::File(f))) => format!(" · {}", f.packing.label()),
            _ => String::new(),
        };
        match self.value(node) {
            Err(e) => format!("Error: {e}"),
            Ok(Value::Compound(t)) => format!("{}{packing}", count(t.len(), "etiqueta")),
            Ok(Value::List(e, items)) => format!(
                "{} × {}",
                items.len(),
                if *e == nbt::END { "sin tipo" } else { crate::type_name(*e) }
            ),
            Ok(v) => match v.array_len() {
                Some(n) => format!(
                    "{}  [{}{}]",
                    count(n, "elemento"),
                    v.format(16),
                    if n > 16 { ", …" } else { "" }
                ),
                None => printable(&v.format(0))
                    .chars()
                    .take(300)
                    .collect::<String>()
                    .replace('\n', "⏎"),
            },
        }
    }

    pub fn mark_dirty(&mut self, node: &Rc<Node>) {
        let Some(owner) = node.owner() else { return };
        match self.get(&owner.path) {
            Ok(Document::File(f)) => f.dirty = true,
            Ok(Document::Region(r)) => {
                if let Some(c) = r.chunks.get_mut(owner.index.get()) {
                    c.dirty = true;
                }
            }
            Err(_) => {}
        }
    }

    /// Whether the document behind a file, region or chunk node (or a tag's owner) has unsaved changes.
    pub fn node_dirty(&self, node: &Rc<Node>) -> bool {
        let target = node.owner().unwrap_or_else(|| node.clone());
        match self.0.get(&nbt::real_path(&target.path)) {
            Some(Document::Region(r)) if target.kind == Kind::Chunk => r.chunks.get(target.index.get()).is_some_and(|c| c.dirty),
            Some(d) => d.dirty(),
            None => false,
        }
    }

    /// Text shown in the editor for a leaf tag; None if it cannot be edited.
    pub fn edit_text(&mut self, node: &Node) -> Option<String> {
        if !matches!(node.kind, Kind::Tag(t) if t != nbt::LIST && t != nbt::COMPOUND) {
            return None;
        }
        match self.value(node) {
            Ok(Value::String(Str::Raw(_))) | Err(_) => None,
            Ok(v) => Some(printable(&v.format(usize::MAX))),
        }
    }

    /// Returns whether anything changed.
    pub fn set_value(&mut self, node: &Node, text: &str) -> Result<bool> {
        let Kind::Tag(id) = node.kind else {
            return Err("No es una etiqueta".into());
        };
        let slot = self.value(node)?;
        let nul = matches!(slot, Value::String(Str::Text(s)) if s.contains('\0'));
        let text = if nul { text.replace('␀', "\0") } else { text.to_string() };
        let value = nbt::parse_value(id, &text)?;
        let changed = *slot != value;
        *slot = value;
        Ok(changed)
    }

    pub fn check_name(&mut self, container: &Node, name: &str, skip: Option<usize>) -> Result<()> {
        if name.is_empty() {
            return Err("El nombre no puede estar vacío".into());
        }
        nbt::check_string(name)?;
        if let Value::Compound(tags) = self.value(container)? {
            let wanted = Str::Text(name.into());
            if tags.iter().enumerate().any(|(i, t)| Some(i) != skip && t.name == wanted) {
                return Err("Ya existe una etiqueta con ese nombre".into());
            }
        }
        Ok(())
    }

    pub fn rename(&mut self, node: &Node, name: &str) -> Result<()> {
        let parent = node.parent.upgrade().ok_or(GONE)?;
        let i = node.index.get();
        self.check_name(&parent, name, Some(i))?;
        match self.value(&parent)? {
            Value::Compound(tags) => match tags.get_mut(i) {
                Some(Tag {
                    name: slot @ Str::Text(_),
                    ..
                }) => {
                    *slot = Str::Text(name.into());
                    Ok(())
                }
                _ => Err("Este nombre no se puede cambiar".into()),
            },
            _ => Err("Los elementos de una lista no tienen nombre".into()),
        }
    }

    /// Appends a default value; returns the new child's (type, position). Lists force their element type.
    pub fn add(&mut self, container: &Node, id: u8, name: &str) -> Result<(u8, usize)> {
        if container.depth_in_document() + 1 >= nbt::MAX_DEPTH {
            return Err("NBT anidado demasiado profundo".into());
        }
        if matches!(self.value(container)?, Value::Compound(_)) {
            self.check_name(container, name, None)?;
        }
        match self.value(container)? {
            Value::Compound(tags) => {
                tags.push(Tag::new(name, Value::default_for(id).ok_or("Tipo no válido")?));
                Ok((id, tags.len() - 1))
            }
            Value::List(element, items) => {
                let id = if *element == nbt::END && items.is_empty() {
                    id
                } else {
                    *element
                };
                items.push(Value::default_for(id).ok_or("Tipo no válido")?);
                *element = id;
                Ok((id, items.len() - 1))
            }
            _ => Err("No admite etiquetas hijas".into()),
        }
    }

    pub fn remove(&mut self, node: &Node) -> Result<()> {
        let parent = node.parent.upgrade().ok_or(GONE)?;
        let i = node.index.get();
        match self.value(&parent)? {
            Value::Compound(tags) if i < tags.len() => drop(tags.remove(i)),
            Value::List(_, items) if i < items.len() => drop(items.remove(i)),
            _ => return Err(GONE.into()),
        }
        Ok(())
    }
}
