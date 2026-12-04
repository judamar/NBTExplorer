# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

NBTExplorer is an editor for Minecraft NBT data: `.dat`/`.nbt`/schematic files (compressed or not), region/anvil files (`.mcr`, `.mca`) and Cubic Chunks regions. It targets Windows (.NET Framework 2.0+), Linux (Mono + `mono-winforms`) and Mac (separate MonoMac UI).

## Build and run

On Linux, `./install-linux.sh` builds the GUI (Release, AnyCPU) and installs a launcher under `~/.local`.

Old-style MSBuild projects: no `dotnet` CLI project format, no NuGet, no tests, no linter. Build with MSBuild (Visual Studio or Mono's `msbuild`).

```sh
msbuild NBTUtil/NBTUtil.csproj /p:Configuration=Debug /p:Platform=AnyCPU      # CLI (also builds NBTModel)
msbuild NBTExplorer/NBTExplorer.csproj /p:Configuration=Debug /p:Platform=AnyCPU  # WinForms GUI

mono NBTUtil/bin/Debug/NBTUtil.exe --path=level.dat/Data --printtree --types
```

- Build individual projects, not `NBTExplorer.sln`: the solution references a Substrate project at `../Substrate/` (outside this repo) and a WiX installer project. The buildable projects use the prebuilt `References/Substrate.dll`.
- Pass `Platform=AnyCPU` for the GUI. Its default is `x86`, and only the AnyCPU configurations define `WINDOWS`.
- `NBTExplorer/NBTExplorerMac.csproj` is stale: it lists sources under `Model\` and at paths that have since moved into `NBTModel/`, and expects a locally built Substrate. Don't assume it builds.
- Source files are listed explicitly (`<Compile Include=...>`), so a new `.cs` file must be added to its `.csproj`.
- Target framework is .NET 2.0: C# 3 syntax is used, but there is no LINQ / `System.Core` in the Windows projects.

## Architecture

- `NBTModel/`: UI-independent library. NBT parsing and serialization itself lives in Substrate (`Substrate.Nbt`, `Substrate.Core`); this wraps it in an editable tree.
- `NBTExplorer/`: GUI. `Windows/` is WinForms, `Mac/` is MonoMac, `Controllers/` holds the WinForms tree and search-rule logic.
- `NBTUtil/`: command-line tool over the same model.

Namespaces don't follow folders: most of `NBTModel/Data` is `NBTExplorer.Model`, `NBTModel/Interop` is `NBTModel.Interop`.

### DataNode tree (`NBTModel/Data/Nodes`)

Everything shown or addressed (directories, files, regions, chunks, tags) is a `DataNode`.

- Children load lazily through `Expand()` / `ExpandCore()`. `Collapse()` refuses to release a modified subtree.
- Edits set `IsDataModified`, which propagates to ancestors. `Save()` recurses into modified children, then calls `SaveCore()` on itself; file and chunk nodes do the actual writing.
- What a node supports is declared by its `Capabilities` flags and `Can*` overrides, with the matching operation methods (`EditNode`, `PasteNode`, ...). `*Capabilities` properties of type `GroupCapabilities` govern multi-selection.
- File types are chosen through `FileTypeRegistry` (filename pattern + factory).

### Model-to-UI inversion (`NBTModel/Interop`)

The model never references a UI toolkit. Dialogs are delegates on the static `FormRegistry`, and the clipboard is an `INbtClipboardController` installed into `NbtClipboardController`. Each front end wires these at startup (`Windows/FormHandlers.cs`, `Mac/FormHandlers.cs`). Unset delegates make edit operations do nothing, so `NBTUtil` modifies tags without them.

Array tag nodes use `#if WINDOWS` to enable hex editing. That symbol is also set in Linux AnyCPU builds, so guard real Win32 calls at runtime (`Interop.IsWindows`).

File and folder pickers go through `Windows/SystemFileDialog.cs` (zenity outside Windows), not `ShowDialog()` directly.

### NBTUtil

`NbtPathEnumerator` (`NBTModel/NbtPath.cs`) resolves `--path` across the filesystem and into NBT data, matching on `NodePathName`, with `*` and `**` wildcards. Each command is a `ConsoleOperation` in `NBTUtil/Ops`, registered in `ConsoleRunner`'s command table and given an option in `ConsoleOptions`.

### Adding a tag type

Touch points: a new `*DataNode` class, `TagDataNode`'s `_tagRegistry` and `DefaultTag`, the icon registration in `Controllers/NodeTreeController.cs`, the toolbar/menu entries in `Windows/MainForm*.cs`, and `NBTUtil/TypePrinter.cs` and `NBTUtil/Ops/EditOperation.cs`. The long array commits (`d29f249` and the two after it) are a worked example.

## GTK editor (`gtk/`)

Independent Rust GTK4/libadwaita rewrite (cargo crate), UI strings in Spanish. `src/nbt.rs` holds format and safe-save logic (no GTK), `src/tree.rs` the node tree and edits, `src/main.rs` the UI, `src/settings.rs` preferences. Run `cargo test` in `gtk/` (`cargo test -- --ignored` drives the real window on a graphical session); `./install-linux-gtk.sh` builds and installs it.

## Vendored code

`NBTExplorer/Vendor/` (HexBox, MultiSelectTreeView) and `NBTUtil/NDesk/` (option parsing) are third-party sources.
