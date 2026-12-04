//! GTK4/libadwaita NBT editor.
mod nbt;
mod settings;
mod tree;

use adw::prelude::*;
use gtk::{gdk, gio, glib, pango};
use settings::{Settings, ACCENTS, DENSITIES, THEMES};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use tree::{Docs, Kind, Node};

use nbt::Value;

const APP_ID: &str = "io.github.nbtexplorer.Gtk";
const WARNING: &str = "No guardes mientras Minecraft tenga el mundo abierto.";
/// (name, badge) indexed by tag id - 1
const TYPES: [(&str, &str); 12] = [
    ("Byte", "B"),
    ("Short", "S"),
    ("Int", "I"),
    ("Long", "L"),
    ("Float", "F"),
    ("Double", "D"),
    ("Array de bytes", "[B]"),
    ("Texto", "T"),
    ("Lista", "[ ]"),
    ("Compuesto", "{ }"),
    ("Array de int", "[I]"),
    ("Array de long", "[L]"),
];
const NAME: usize = 0;
const TYPE: usize = 1;
const VALUE: usize = 2;

pub fn type_name(id: u8) -> &'static str {
    TYPES.get(usize::from(id).wrapping_sub(1)).map_or("?", |t| t.0)
}

struct Bound {
    item: gtk::ListItem,
    column: usize,
    expanded: Option<(gtk::TreeListRow, glib::SignalHandlerId)>,
}

type Check = Rc<dyn Fn() -> nbt::Result<()>>;
/// Pending depth-first search: nodes still to visit and folders already seen (symlink loops).
type Search = (Vec<Rc<Node>>, HashSet<PathBuf>);
type Action = (&'static str, fn(&Rc<Ui>));
type Slot = fn(&mut Settings) -> &mut String;
type Combo = (&'static str, &'static [(&'static str, &'static str)], String, Slot);

struct Ui {
    window: adw::ApplicationWindow,
    roots: gio::ListStore,
    tree: gtk::TreeListModel,
    selection: gtk::SingleSelection,
    view: gtk::ColumnView,
    title: adw::WindowTitle,
    banner: adw::Banner,
    stack: gtk::Stack,
    toasts: adw::ToastOverlay,
    search_bar: gtk::SearchBar,
    search_entry: gtk::SearchEntry,
    css: gtk::CssProvider,
    docs: RefCell<Docs>,
    search: RefCell<Option<Search>>,
    settings: RefCell<Settings>,
    bound: RefCell<Vec<Bound>>,
    scroll: Cell<f64>,
}

fn label() -> gtk::Label {
    gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).build()
}

fn edit_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    for (text, action) in [
        ("Editar valor…", "win.edit"),
        ("Renombrar… (F2)", "win.rename"),
        ("Añadir etiqueta… (Ins)", "win.add"),
        ("Eliminar… (Supr)", "win.delete"),
    ] {
        menu.append(Some(text), Some(action));
    }
    menu
}

fn row_node(item: &gtk::ListItem) -> Option<(gtk::TreeListRow, Rc<Node>)> {
    let row = item.item().and_downcast::<gtk::TreeListRow>()?;
    let node = Node::from_object(&row.item()?)?;
    Some((row, node))
}

impl Ui {
    fn new(app: &adw::Application) -> Rc<Ui> {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("NBTExplorer")
            .default_width(1000)
            .default_height(700)
            .build();
        window.add_css_class("nbt");
        let css = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(&WidgetExt::display(&window), &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);

        let roots = gio::ListStore::new::<glib::BoxedAnyObject>();
        let tree = gtk::TreeListModel::new(roots.clone(), false, false, |o| {
            Node::from_object(o).and_then(|n| n.store.clone()).map(|s| s.upcast())
        });
        let selection = gtk::SingleSelection::new(Some(tree.clone()));
        let view = gtk::ColumnView::new(Some(selection.clone()));
        view.add_css_class("nbt-tree");

        let header = adw::HeaderBar::new();
        let title = adw::WindowTitle::new("NBTExplorer", "");
        header.set_title_widget(Some(&title));
        for (icon, tip, action) in [
            ("document-open-symbolic", "Abrir archivo (Ctrl+O)", "win.open"),
            ("folder-symbolic", "Abrir carpeta (Ctrl+Mayús+O)", "win.open-folder"),
        ] {
            header.pack_start(
                &gtk::Button::builder()
                    .icon_name(icon)
                    .tooltip_text(tip)
                    .action_name(action)
                    .build(),
            );
        }
        let menu = gio::Menu::new();
        menu.append_section(None, &edit_menu());
        let view_menu = gio::Menu::new();
        for (text, action) in [
            ("Ampliar", "win.zoom-in"),
            ("Reducir", "win.zoom-out"),
            ("Tamaño normal", "win.zoom-reset"),
            ("Preferencias", "win.preferences"),
        ] {
            view_menu.append(Some(text), Some(action));
        }
        menu.append_section(None, &view_menu);
        header.pack_end(
            &gtk::MenuButton::builder()
                .icon_name("open-menu-symbolic")
                .menu_model(&menu)
                .tooltip_text("Menú")
                .primary(true)
                .build(),
        );
        let search_button = gtk::ToggleButton::builder()
            .icon_name("system-search-symbolic")
            .tooltip_text("Buscar (Ctrl+F)")
            .build();
        header.pack_end(&search_button);
        header.pack_end(
            &gtk::Button::builder()
                .icon_name("document-save-symbolic")
                .tooltip_text("Guardar (Ctrl+S)")
                .action_name("win.save")
                .build(),
        );

        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text("Buscar nombre o valor (Intro: siguiente)")
            .hexpand(true)
            .build();
        let search_bar = gtk::SearchBar::builder()
            .child(&adw::Clamp::builder().child(&search_entry).maximum_size(600).build())
            .build();
        search_bar.connect_entry(&search_entry);
        search_button
            .bind_property("active", &search_bar, "search-mode-enabled")
            .bidirectional()
            .build();

        let banner = adw::Banner::new(WARNING);
        let empty = adw::StatusPage::builder()
            .icon_name("folder-open-symbolic")
            .title("Abre datos NBT")
            .description(format!(
                "Archivos .dat, .nbt, .schematic, regiones .mca/.mcr o una carpeta de mundo.\n{WARNING}"
            ))
            .build();
        let buttons = gtk::Box::builder().spacing(12).halign(gtk::Align::Center).build();
        for (text, action, style) in [
            ("Abrir archivo", "win.open", Some("suggested-action")),
            ("Abrir carpeta", "win.open-folder", None),
        ] {
            let b = gtk::Button::builder().label(text).action_name(action).build();
            b.add_css_class("pill");
            if let Some(s) = style {
                b.add_css_class(s);
            }
            buttons.append(&b);
        }
        empty.set_child(Some(&buttons));
        let stack = gtk::Stack::new();
        stack.add_named(&empty, Some("empty"));
        stack.add_named(
            &gtk::ScrolledWindow::builder().child(&view).vexpand(true).build(),
            Some("tree"),
        );

        let toolbar = adw::ToolbarView::new();
        toolbar.set_content(Some(&stack));
        toolbar.add_top_bar(&header);
        toolbar.add_top_bar(&search_bar);
        toolbar.add_top_bar(&banner);
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&toolbar));
        window.set_content(Some(&toasts));

        let ui = Rc::new(Ui {
            window,
            roots,
            tree,
            selection,
            view,
            title,
            banner,
            stack,
            toasts,
            search_bar,
            search_entry,
            css,
            docs: Default::default(),
            search: Default::default(),
            settings: RefCell::new(Settings::load()),
            bound: Default::default(),
            scroll: Cell::new(0.0),
        });
        ui.connect();
        ui.apply_settings();
        ui.refresh_state();
        ui
    }

    fn connect(self: &Rc<Self>) {
        for (column, title, width) in [(NAME, "Nombre", 420), (TYPE, "Tipo", 150), (VALUE, "Valor", -1)] {
            let factory = gtk::SignalListItemFactory::new();
            let ui = self.clone();
            factory.connect_setup(move |_, o| {
                if let Some(item) = o.downcast_ref::<gtk::ListItem>() {
                    ui.setup_cell(item, column);
                }
            });
            let ui = self.clone();
            factory.connect_bind(move |_, o| {
                if let Some(item) = o.downcast_ref::<gtk::ListItem>() {
                    ui.bind_cell(item, column);
                }
            });
            let ui = self.clone();
            factory.connect_unbind(move |_, o| {
                let mut bound = ui.bound.borrow_mut();
                if let Some(i) = bound.iter().position(|b| b.item.upcast_ref::<glib::Object>() == o) {
                    if let Some((row, handler)) = bound.swap_remove(i).expanded {
                        row.disconnect(handler);
                    }
                }
            });
            let c = gtk::ColumnViewColumn::new(Some(title), Some(factory));
            c.set_resizable(true);
            c.set_expand(column == VALUE);
            c.set_fixed_width(width);
            self.view.append_column(&c);
        }

        let ui = self.clone();
        self.view.connect_activate(move |_, position| {
            let Some(row) = ui.tree.item(position).and_downcast::<gtk::TreeListRow>() else {
                return;
            };
            if row
                .item()
                .and_then(|o| Node::from_object(&o))
                .is_some_and(|n| n.store.is_none())
            {
                ui.selection.set_selected(position);
                ui.edit_dialog();
            } else {
                row.set_expanded(!row.is_expanded());
            }
        });
        let ui = self.clone();
        self.selection.connect_selected_item_notify(move |_| ui.update_actions());

        let keys = gtk::ShortcutController::new();
        for (trigger, action) in [("Delete", "win.delete"), ("F2", "win.rename"), ("Insert", "win.add")] {
            keys.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string(trigger),
                Some(gtk::NamedAction::new(action)),
            ));
        }
        self.view.add_controller(keys);

        let ui = self.clone();
        self.search_entry.connect_activate(move |_| ui.find_next());
        let ui = self.clone();
        self.search_entry.connect_changed(move |_| *ui.search.borrow_mut() = None);

        let actions: [Action; 13] = [
            ("open", |u| u.choose_files()),
            ("open-folder", |u| u.choose_folder()),
            ("save", |u| {
                u.save();
            }),
            ("search", |u| {
                u.search_bar.set_search_mode(true);
                u.search_entry.grab_focus();
            }),
            ("preferences", |u| {
                u.preferences();
            }),
            ("edit", |u| u.edit_dialog()),
            ("rename", |u| u.rename_dialog()),
            ("add", |u| u.add_dialog()),
            ("delete", |u| u.delete_dialog()),
            ("close", |u| u.window.close()),
            ("zoom-in", |u| u.zoom(Some(0.1))),
            ("zoom-out", |u| u.zoom(Some(-0.1))),
            ("zoom-reset", |u| u.zoom(None)),
        ];
        for (name, run) in actions {
            let action = gio::SimpleAction::new(name, None);
            let ui = self.clone();
            action.connect_activate(move |_, _| run(&ui));
            self.window.add_action(&action);
        }

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
        let ui = self.clone();
        scroll.connect_scroll(move |c, _, mut dy| {
            if !c.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
                return glib::Propagation::Proceed;
            }
            // touchpads send many small deltas: step once per whole unit
            if c.unit() == gdk::ScrollUnit::Surface {
                dy /= 40.0;
            }
            let total = ui.scroll.get() + dy;
            if total.abs() >= 1.0 {
                ui.zoom(Some(if total > 0.0 { -0.1 } else { 0.1 }));
                ui.scroll.set(0.0);
            } else {
                ui.scroll.set(total);
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(scroll);

        let ui = self.clone();
        self.window.connect_close_request(move |_| {
            if !ui.docs.borrow().dirty() {
                return glib::Propagation::Proceed;
            }
            let window = ui.window.clone();
            ui.guard_unsaved(move || window.destroy());
            glib::Propagation::Stop
        });
    }

    // ---- cells

    fn setup_cell(self: &Rc<Self>, item: &gtk::ListItem, column: usize) {
        let child: gtk::Widget = if column == NAME {
            let row = gtk::Box::builder().spacing(8).build();
            row.append(&gtk::Image::new());
            row.append(&gtk::Label::builder().width_chars(3).valign(gtk::Align::Center).build());
            row.append(&label());
            let expander = gtk::TreeExpander::new();
            expander.set_child(Some(&row));
            expander.upcast()
        } else {
            let l = label();
            if column == TYPE {
                l.add_css_class("dim-label");
            }
            l.upcast()
        };
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let (ui, weak) = (self.clone(), item.downgrade());
        click.connect_pressed(move |gesture, _, x, y| {
            let (Some(item), Some(widget)) = (weak.upgrade(), gesture.widget()) else {
                return;
            };
            ui.selection.set_selected(item.position());
            let popover = gtk::PopoverMenu::from_model(Some(&edit_menu()));
            popover.set_parent(&widget);
            popover.set_has_arrow(false);
            popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            popover.connect_closed(|p| {
                let p = p.clone();
                glib::idle_add_local_once(move || p.unparent());
            });
            popover.popup();
        });
        child.add_controller(click);
        item.set_child(Some(&child));
    }

    fn bind_cell(self: &Rc<Self>, item: &gtk::ListItem, column: usize) {
        let expanded = row_node(item).filter(|_| column == NAME).map(|(row, _)| {
            let ui = self.clone();
            let handler = row.connect_expanded_notify(move |row| ui.on_expanded(row));
            (row, handler)
        });
        self.bound.borrow_mut().push(Bound {
            item: item.clone(),
            column,
            expanded,
        });
        self.render(item, column);
    }

    fn render(&self, item: &gtk::ListItem, column: usize) {
        let (Some((row, node)), Some(child)) = (row_node(item), item.child()) else {
            return;
        };
        match column {
            NAME => {
                let Ok(expander) = child.downcast::<gtk::TreeExpander>() else {
                    return;
                };
                expander.set_list_row(Some(&row));
                let Some(icon) = expander.child().and_then(|b| b.first_child()).and_downcast::<gtk::Image>() else {
                    return;
                };
                let Some(badge) = icon.next_sibling().and_downcast::<gtk::Label>() else {
                    return;
                };
                let Some(text) = badge.next_sibling().and_downcast::<gtk::Label>() else {
                    return;
                };
                let tag = if let Kind::Tag(t) = node.kind { Some(t) } else { None };
                icon.set_visible(tag.is_none());
                badge.set_visible(tag.is_some());
                if let Some(t) = tag {
                    badge.set_label(TYPES.get(usize::from(t).wrapping_sub(1)).map_or("?", |t| t.1));
                    badge.set_css_classes(&["badge", &format!("tag-{t}")]);
                }
                icon.set_icon_name(Some(match node.kind {
                    Kind::Dir => "folder-symbolic",
                    Kind::Region => "view-grid-symbolic",
                    Kind::Chunk => "package-x-generic-symbolic",
                    _ => "text-x-generic-symbolic",
                }));
                let name = self.docs.borrow_mut().name(&node);
                let dirty = node.dirty.get();
                text.set_label(&format!("{}{}", if dirty { "● " } else { "" }, tree::printable(&name)));
                text.set_css_classes(if dirty { &["modified"] } else { &[] });
            }
            _ => {
                let Ok(l) = child.downcast::<gtk::Label>() else {
                    return;
                };
                if column == TYPE {
                    l.set_label(match node.kind {
                        Kind::Dir => "Carpeta",
                        Kind::File => "Archivo NBT",
                        Kind::Region => "Región",
                        Kind::Chunk => "Chunk",
                        Kind::Tag(t) => type_name(t),
                    });
                } else {
                    let summary = self.docs.borrow_mut().summary(&node);
                    l.set_label(&tree::printable(&summary));
                }
            }
        }
    }

    fn redraw(&self) {
        let cells: Vec<_> = self.bound.borrow().iter().map(|b| (b.item.clone(), b.column)).collect();
        for (item, column) in cells {
            self.render(&item, column);
        }
    }

    /// Create the child nodes once.
    fn load(&self, node: &Rc<Node>) -> nbt::Result<()> {
        let result = self.fill(node);
        self.redraw();
        result
    }

    /// `load` without redrawing, for nodes that are not in the tree yet.
    fn fill(&self, node: &Rc<Node>) -> nbt::Result<()> {
        let Some(store) = &node.store else { return Ok(()) };
        if node.loaded.get() {
            return Ok(());
        }
        let children = self.docs.borrow_mut().child_nodes(node); // borrow ends before the store signals
        match children {
            Ok(children) => {
                node.loaded.set(true);
                node.error.replace(None);
                store.splice(0, 0, &tree::objects(&children));
                Ok(())
            }
            Err(e) => {
                node.error.replace(Some(e.clone()));
                Err(e)
            }
        }
    }

    fn on_expanded(&self, row: &gtk::TreeListRow) {
        if !row.is_expanded() {
            return;
        }
        let Some(node) = row.item().and_then(|o| Node::from_object(&o)) else {
            return;
        };
        if let Err(e) = self.load(&node) {
            row.set_expanded(false);
            let name = self.docs.borrow_mut().name(&node);
            self.error(&format!("No se pudo abrir «{name}»"), &e);
        }
    }

    // ---- opening and saving

    fn error(&self, heading: &str, body: &str) {
        let dialog = adw::AlertDialog::new(Some(heading), Some(&tree::printable(body)));
        dialog.add_response("ok", "Aceptar");
        dialog.present(Some(&self.window));
    }

    fn toast(&self, text: &str) {
        self.toasts.dismiss_all();
        self.toasts
            .add_toast(adw::Toast::builder().title(text).timeout(2).use_markup(false).build());
    }

    /// Run `proceed` now, or after the user saves or discards pending changes.
    fn guard_unsaved(self: &Rc<Self>, proceed: impl Fn() + 'static) {
        if !self.docs.borrow().dirty() {
            proceed();
            return;
        }
        let dialog = adw::AlertDialog::new(
            Some("¿Guardar los cambios?"),
            Some(&format!("Hay cambios sin guardar.\n{WARNING}")),
        );
        dialog.add_responses(&[("cancel", "Cancelar"), ("discard", "Descartar"), ("save", "Guardar")]);
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("save"));
        dialog.set_close_response("cancel");
        let ui = self.clone();
        dialog.connect_response(None, move |_, response| {
            if response == "discard" || (response == "save" && ui.save()) {
                proceed();
            }
        });
        dialog.present(Some(&self.window));
    }

    fn open_paths(self: &Rc<Self>, paths: Vec<PathBuf>) {
        let ui = self.clone();
        self.guard_unsaved(move || ui.replace_content(&paths));
    }

    fn replace_content(&self, paths: &[PathBuf]) {
        let previous = self.docs.take();
        let (mut opened, mut errors, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
        for path in paths {
            let path = std::path::absolute(path).unwrap_or_else(|_| path.clone());
            if !seen.insert(nbt::real_path(&path)) {
                continue;
            }
            let region = path
                .file_name()
                .is_some_and(|n| nbt::region_coords(&n.to_string_lossy()).is_some());
            let kind = if path.is_dir() {
                Kind::Dir
            } else if region {
                Kind::Region
            } else {
                Kind::File
            };
            let node = Node::new(kind, Default::default(), path.clone(), 0);
            match self.fill(&node) {
                Ok(()) => opened.push(node),
                Err(e) => errors.push(format!("{}: {e}", path.display())),
            }
        }
        if opened.is_empty() {
            self.docs.replace(previous);
        } else {
            *self.search.borrow_mut() = None;
            self.roots.splice(0, self.roots.n_items(), &tree::objects(&opened));
            for i in (0..opened.len() as u32).rev() {
                if let Some(row) = self.tree.child_row(i) {
                    row.set_expanded(true);
                }
            }
            self.selection.set_selected(0);
            self.view.grab_focus();
        }
        if !errors.is_empty() {
            self.error("No se pudo abrir", &errors.join("\n"));
        }
        self.redraw();
        self.refresh_state();
    }

    fn dialog_failed(&self, e: glib::Error) {
        if !e.matches(gtk::DialogError::Dismissed) {
            self.error("No se pudo abrir", e.message());
        }
    }

    fn choose_files(self: &Rc<Self>) {
        let known = gtk::FileFilter::new();
        known.set_name(Some("Datos NBT y regiones"));
        for suffix in ["dat", "nbt", "schematic", "dat_mcr", "dat_old", "bpt", "rc", "mca", "mcr"] {
            known.add_pattern(&format!("*.{suffix}"));
        }
        let all = gtk::FileFilter::new();
        all.set_name(Some("Todos los archivos"));
        all.add_pattern("*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&known);
        filters.append(&all);
        let dialog = gtk::FileDialog::builder()
            .title("Abrir archivo NBT")
            .filters(&filters)
            .build();
        let ui = self.clone();
        dialog.open_multiple(Some(&self.window), gio::Cancellable::NONE, move |result| match result {
            Ok(files) => {
                let paths: Vec<PathBuf> = (0..files.n_items())
                    .filter_map(|i| files.item(i).and_downcast::<gio::File>())
                    .filter_map(|f| f.path())
                    .collect();
                ui.open_paths(paths);
            }
            Err(e) => ui.dialog_failed(e),
        });
    }

    fn choose_folder(self: &Rc<Self>) {
        let dialog = gtk::FileDialog::builder().title("Abrir carpeta").build();
        let ui = self.clone();
        dialog.select_folder(Some(&self.window), gio::Cancellable::NONE, move |result| match result {
            Ok(folder) => ui.open_paths(folder.path().into_iter().collect()),
            Err(e) => ui.dialog_failed(e),
        });
    }

    fn save(&self) -> bool {
        let (mut saved, mut errors) = (0, Vec::new());
        for doc in self.docs.borrow_mut().0.values_mut().filter(|d| d.dirty()) {
            match doc.save() {
                Ok(()) => saved += 1,
                Err(e) => errors.push(format!("{}: {e}", doc.path().display())),
            }
        }
        for root in tree::nodes(&self.roots) {
            self.clear_saved(&root);
        }
        self.redraw();
        self.refresh_state();
        if !errors.is_empty() {
            self.error("No se pudo guardar", &errors.join("\n\n"));
        } else if saved > 0 {
            self.toast("Guardado (copia original en .bak)");
        }
        errors.is_empty()
    }

    fn clear_saved(&self, node: &Rc<Node>) -> bool {
        let below = node.children().iter().fold(false, |any, c| self.clear_saved(c) | any);
        if node.dirty.get() {
            let dirty = if node.kind == Kind::Dir {
                below
            } else {
                self.docs.borrow().node_dirty(node)
            };
            node.dirty.set(dirty);
        }
        node.dirty.get()
    }

    fn refresh_state(&self) {
        let dirty = self.docs.borrow().dirty();
        let roots = tree::nodes(&self.roots);
        let (mut title, subtitle) = match &roots[..] {
            [one] => (one.file_name(), one.path.display().to_string()),
            [] => ("NBTExplorer".into(), String::new()),
            many => ("NBTExplorer".into(), format!("{} elementos", many.len())),
        };
        if dirty {
            title = format!("● {title}");
        }
        self.title.set_title(&title);
        self.title.set_subtitle(&subtitle);
        self.window.set_title(Some(&title));
        self.banner.set_revealed(dirty);
        self.stack
            .set_visible_child_name(if roots.is_empty() { "empty" } else { "tree" });
        self.update_actions();
    }

    // ---- editing

    fn selected(&self) -> Option<Rc<Node>> {
        let row = self.selection.selected_item().and_downcast::<gtk::TreeListRow>()?;
        Node::from_object(&row.item()?)
    }

    fn can(&self, action: &str, node: &Node) -> bool {
        let mut docs = self.docs.borrow_mut();
        match (action, node.kind) {
            (_, Kind::Dir | Kind::Region) => false,
            // chunks are only decoded on demand, so don't force it just to grey out a menu entry
            ("add", Kind::File | Kind::Chunk) if !node.loaded.get() => node.error.borrow().is_none(),
            ("add", _) => matches!(docs.value(node), Ok(Value::List(..) | Value::Compound(_))),
            (_, Kind::File | Kind::Chunk) => false,
            ("edit", _) => node.store.is_none() && !matches!(docs.value(node), Ok(Value::String(nbt::Str::Raw(_))) | Err(_)),
            ("rename", _) => node.parent.upgrade().is_some_and(|p| {
                matches!(docs.value(&p), Ok(Value::Compound(t)) if t.get(node.index.get()).is_some_and(|t| matches!(t.name, nbt::Str::Text(_))))
            }),
            _ => true,
        }
    }

    fn update_actions(&self) {
        let node = self.selected();
        let enable = |name: &str, on: bool| {
            if let Some(a) = self.window.lookup_action(name).and_downcast::<gio::SimpleAction>() {
                a.set_enabled(on);
            }
        };
        for name in ["edit", "rename", "add", "delete"] {
            enable(name, node.as_ref().is_some_and(|n| self.can(name, n)));
        }
        enable("save", self.docs.borrow().dirty());
    }

    /// Whether the node is still part of the tree (content can be replaced while a dialog is open).
    fn attached(&self, node: &Rc<Node>) -> bool {
        match node.parent.upgrade() {
            Some(p) => p.children().iter().any(|c| Rc::ptr_eq(c, node)) && self.attached(&p),
            None => tree::nodes(&self.roots).iter().any(|c| Rc::ptr_eq(c, node)),
        }
    }

    /// Mark the owning document dirty and refresh every view of it.
    fn modified(&self, node: &Rc<Node>) {
        self.docs.borrow_mut().mark_dirty(node);
        *self.search.borrow_mut() = None;
        let mut walk = Some(node.clone());
        while let Some(n) = walk {
            n.dirty.set(true);
            walk = n.parent.upgrade();
        }
        // the same file can be reachable twice (symlinks); rebuild the other views
        if let Some(owner) = node.owner() {
            let real = nbt::real_path(&owner.path);
            let mut pending = tree::nodes(&self.roots);
            while let Some(other) = pending.pop() {
                if matches!(other.kind, Kind::Dir | Kind::Region) {
                    pending.extend(other.children());
                }
                if other.kind == owner.kind
                    && !Rc::ptr_eq(&other, &owner)
                    && other.loaded.get()
                    && other.index.get() == owner.index.get()
                    && nbt::real_path(&other.path) == real
                {
                    if let Some(store) = &other.store {
                        other.loaded.set(false);
                        store.remove_all();
                        if let Err(e) = self.load(&other) {
                            self.error("No se pudo recargar", &e);
                        }
                    }
                }
            }
        }
        self.redraw();
        self.refresh_state();
    }

    fn set_value(&self, node: &Rc<Node>, text: &str) -> nbt::Result<()> {
        let changed = self.docs.borrow_mut().set_value(node, text)?;
        if changed {
            self.modified(node);
        }
        Ok(())
    }

    fn rename(&self, node: &Rc<Node>, name: &str) -> nbt::Result<()> {
        self.docs.borrow_mut().rename(node, name)?;
        self.modified(node);
        Ok(())
    }

    fn add_child(&self, node: &Rc<Node>, id: u8, name: &str) -> nbt::Result<Rc<Node>> {
        self.load(node)?;
        let (id, index) = self.docs.borrow_mut().add(node, id, name)?;
        let child = Node::new(Kind::Tag(id), Rc::downgrade(node), PathBuf::new(), index);
        if let Some(store) = &node.store {
            store.append(&glib::BoxedAnyObject::new(child.clone()));
        }
        self.modified(&child);
        Ok(child)
    }

    fn delete(&self, node: &Rc<Node>) -> nbt::Result<()> {
        let parent = node.parent.upgrade().ok_or("La etiqueta ya no existe")?;
        let siblings = parent.children();
        let position = siblings
            .iter()
            .position(|c| Rc::ptr_eq(c, node))
            .ok_or("La etiqueta ya no existe")?;
        self.docs.borrow_mut().remove(node)?;
        for sibling in &siblings[position + 1..] {
            sibling.index.set(sibling.index.get() - 1);
        }
        if let Some(store) = &parent.store {
            store.remove(position as u32);
        }
        self.modified(&parent);
        Ok(())
    }

    /// Alert dialog whose accept button is only enabled while `check` succeeds.
    #[allow(clippy::too_many_arguments)] // one private helper for four dialogs
    fn form(
        self: &Rc<Self>,
        node: &Rc<Node>,
        heading: &str,
        body: &impl IsA<gtk::Widget>,
        ok: &str,
        check: Check,
        accept: impl Fn(&Rc<Ui>) -> nbt::Result<()> + 'static,
        destructive: bool,
    ) -> Rc<dyn Fn()> {
        let dialog = adw::AlertDialog::new(Some(heading), None);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.append(body);
        let message = gtk::Label::builder().wrap(true).xalign(0.0).build();
        message.add_css_class("error");
        content.append(&message);
        dialog.set_extra_child(Some(&content));
        dialog.add_responses(&[("cancel", "Cancelar"), ("ok", ok)]);
        dialog.set_response_appearance(
            "ok",
            if destructive {
                adw::ResponseAppearance::Destructive
            } else {
                adw::ResponseAppearance::Suggested
            },
        );
        dialog.set_default_response(Some(if destructive { "cancel" } else { "ok" }));
        dialog.set_close_response("cancel");
        let weak = dialog.downgrade();
        let validate: Rc<dyn Fn()> = Rc::new(move || {
            let Some(dialog) = weak.upgrade() else { return };
            let problem = check().err().unwrap_or_default();
            message.set_label(&problem);
            message.set_visible(!problem.is_empty());
            dialog.set_response_enabled("ok", problem.is_empty());
        });
        let (ui, node) = (self.clone(), node.clone());
        dialog.connect_response(Some("ok"), move |_, _| {
            let result = if ui.attached(&node) {
                accept(&ui)
            } else {
                Err("La etiqueta ya no existe".into())
            };
            if let Err(e) = result {
                ui.error("No se pudo aplicar", &e);
            }
        });
        validate();
        dialog.present(Some(&self.window));
        validate
    }

    fn edit_dialog(self: &Rc<Self>) {
        let Some(node) = self.selected() else { return };
        let Some(original) = self.docs.borrow_mut().edit_text(&node) else {
            return;
        };
        let Kind::Tag(id) = node.kind else { return };
        let name = self.docs.borrow_mut().name(&node);
        let array = matches!(id, nbt::BYTE_ARRAY | nbt::INT_ARRAY | nbt::LONG_ARRAY);
        let (body, buffer, entry): (gtk::Widget, Option<gtk::TextBuffer>, Option<gtk::Entry>) =
            if array || original.contains('\n') {
                // shortcut: arrays are edited as one text blob; needs a paged editor for millions of elements.
                let view = gtk::TextView::builder()
                    .wrap_mode(gtk::WrapMode::WordChar)
                    .monospace(true)
                    .top_margin(8)
                    .bottom_margin(8)
                    .left_margin(8)
                    .right_margin(8)
                    .build();
                view.buffer().set_text(&original);
                let scrolled = gtk::ScrolledWindow::builder()
                    .child(&view)
                    .min_content_height(240)
                    .min_content_width(360)
                    .build();
                scrolled.add_css_class("card");
                (scrolled.upcast(), Some(view.buffer()), None)
            } else {
                let entry = gtk::Entry::builder()
                    .text(&original)
                    .activates_default(true)
                    .width_chars(36)
                    .build();
                (entry.clone().upcast(), None, Some(entry))
            };
        let text: Rc<dyn Fn() -> String> = match (&buffer, &entry) {
            (Some(b), _) => {
                let b = b.clone();
                Rc::new(move || b.text(&b.start_iter(), &b.end_iter(), true).to_string())
            }
            (_, Some(e)) => {
                let e = e.clone();
                Rc::new(move || e.text().to_string())
            }
            _ => return,
        };
        // unchanged text keeps the original bytes (NaN payloads and the like)
        let (t, o) = (text.clone(), original.clone());
        let check: Check = Rc::new(move || {
            let now = t();
            if now == o {
                Ok(())
            } else {
                nbt::parse_value(id, &now).map(drop)
            }
        });
        let target = node.clone();
        let validate = self.form(
            &node,
            &format!("Editar {} «{name}»", type_name(id)),
            &body,
            "Aplicar",
            check,
            move |ui| {
                let now = text();
                if now == original {
                    Ok(())
                } else {
                    ui.set_value(&target, &now)
                }
            },
            false,
        );
        if let Some(b) = buffer {
            let v = validate.clone();
            b.connect_changed(move |_| v());
        }
        if let Some(e) = entry {
            e.connect_changed(move |_| validate());
        }
    }

    fn rename_dialog(self: &Rc<Self>) {
        let Some(node) = self.selected().filter(|n| self.can("rename", n)) else {
            return;
        };
        let Some(parent) = node.parent.upgrade() else {
            return;
        };
        let original = self.docs.borrow_mut().name(&node);
        let entry = gtk::Entry::builder().text(&original).activates_default(true).build();
        let (ui, e, o, n) = (self.clone(), entry.clone(), original.clone(), node.clone());
        let check: Check = Rc::new(move || {
            let now = e.text();
            if now == o.as_str() {
                Ok(())
            } else {
                ui.docs.borrow_mut().check_name(&parent, &now, Some(n.index.get()))
            }
        });
        let (e, n) = (entry.clone(), node.clone());
        let validate = self.form(
            &node,
            &format!("Renombrar «{original}»"),
            &entry,
            "Renombrar",
            check,
            move |ui| {
                let now = e.text();
                if now == original.as_str() {
                    Ok(())
                } else {
                    ui.rename(&n, &now)
                }
            },
            false,
        );
        entry.connect_changed(move |_| validate());
    }

    fn add_dialog(self: &Rc<Self>) {
        let Some(node) = self.selected().filter(|n| self.can("add", n)) else {
            return;
        };
        if let Err(e) = self.load(&node) {
            self.error("No se pudo abrir", &e);
            return;
        }
        let (in_list, forced) = match self.docs.borrow_mut().value(&node) {
            Ok(Value::List(e, items)) => (true, (*e != nbt::END || !items.is_empty()).then_some(*e)),
            Ok(Value::Compound(_)) => (false, None),
            _ => return,
        };
        let ids: Vec<u8> = forced.map_or_else(|| (1..=12).collect(), |f| vec![f]);
        let names: Vec<&str> = ids.iter().map(|&i| type_name(i)).collect();
        let types = gtk::DropDown::from_strings(&names);
        types.set_sensitive(forced.is_none());
        let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
        body.append(&types);
        let entry = gtk::Entry::builder()
            .placeholder_text("Nombre")
            .activates_default(true)
            .build();
        if !in_list {
            body.append(&entry);
        }
        let (ui, e, n) = (self.clone(), entry.clone(), node.clone());
        let check: Check = Rc::new(move || {
            if in_list {
                Ok(())
            } else {
                ui.docs.borrow_mut().check_name(&n, &e.text(), None)
            }
        });
        let name = self.docs.borrow_mut().name(&node);
        let (e, n) = (entry.clone(), node.clone());
        let validate = self.form(
            &node,
            &format!("Añadir a «{name}»"),
            &body,
            "Añadir",
            check,
            move |ui| {
                let id = ids.get(types.selected() as usize).copied().ok_or("Elige un tipo")?;
                let child = ui.add_child(&n, id, &e.text())?;
                ui.reveal(&child);
                Ok(())
            },
            false,
        );
        entry.connect_changed(move |_| validate());
    }

    fn delete_dialog(self: &Rc<Self>) {
        let Some(node) = self.selected().filter(|n| self.can("delete", n)) else {
            return;
        };
        let name = self.docs.borrow_mut().name(&node);
        let body = gtk::Label::builder()
            .label("Se eliminará la etiqueta y todo su contenido.")
            .wrap(true)
            .build();
        let n = node.clone();
        self.form(
            &node,
            &format!("¿Eliminar «{name}»?"),
            &body,
            "Eliminar",
            Rc::new(|| Ok(())),
            move |ui| ui.delete(&n),
            true,
        );
    }

    // ---- search

    /// Next match in tree order, or None when the walk is over.
    // shortcut: synchronous walk that loads every file of the opened folder; chunk contents are only searched
    // once opened. Move to a worker with progress if big worlds make this stall.
    fn next_match(&self, query: &str, search: &mut Search) -> Option<Rc<Node>> {
        let (pending, seen) = search;
        while let Some(node) = pending.pop() {
            if node.kind == Kind::Dir && !seen.insert(nbt::real_path(&node.path)) {
                continue;
            }
            let (found, closed_chunk) = {
                let mut docs = self.docs.borrow_mut();
                let mut text = docs.name(&node);
                if node.store.is_none() {
                    if let Ok(v) = docs.value(&node) {
                        text.push('\n');
                        text.push_str(&tree::printable(&v.format(usize::MAX)));
                    }
                }
                let closed = node.kind == Kind::Chunk
                    && match docs.get(&node.path) {
                        Ok(nbt::Document::Region(r)) => r.chunks.get(node.index.get()).is_none_or(|c| c.root.is_none()),
                        _ => true,
                    };
                (text.to_lowercase().contains(query), closed)
            };
            if !closed_chunk && self.load(&node).is_ok() {
                pending.extend(node.children().into_iter().rev());
            }
            if found {
                return Some(node);
            }
        }
        None
    }

    fn find_next(&self) {
        let query = self.search_entry.text().to_lowercase();
        if query.is_empty() {
            return;
        }
        let mut search = self
            .search
            .take()
            .unwrap_or_else(|| (tree::nodes(&self.roots).into_iter().rev().collect(), HashSet::new()));
        match self.next_match(&query, &mut search) {
            Some(node) => {
                *self.search.borrow_mut() = Some(search);
                self.reveal(&node);
            }
            None => self.toast("No hay más coincidencias"),
        }
    }

    /// Expand the ancestors of a node, select it and scroll to it.
    fn reveal(&self, node: &Rc<Node>) {
        let mut chain = vec![node.clone()];
        while let Some(p) = chain.last().and_then(|n| n.parent.upgrade()) {
            chain.push(p);
        }
        let mut row: Option<gtk::TreeListRow> = None;
        for item in chain.iter().rev() {
            let siblings = match &row {
                Some(r) => {
                    r.set_expanded(true);
                    r.item()
                        .and_then(|o| Node::from_object(&o))
                        .map(|n| n.children())
                        .unwrap_or_default()
                }
                None => tree::nodes(&self.roots),
            };
            let Some(i) = siblings.iter().position(|s| Rc::ptr_eq(s, item)) else {
                return;
            };
            row = match &row {
                Some(r) => r.child_row(i as u32),
                None => self.tree.child_row(i as u32),
            };
            if row.is_none() {
                return;
            }
        }
        if let Some(row) = row {
            self.selection.set_selected(row.position());
            self.view.scroll_to(
                row.position(),
                None::<&gtk::ColumnViewColumn>,
                gtk::ListScrollFlags::NONE,
                None,
            );
        }
    }

    // ---- appearance

    fn apply_settings(&self) {
        let s = self.settings.borrow();
        adw::StyleManager::default().set_color_scheme(match s.theme.as_str() {
            "light" => adw::ColorScheme::ForceLight,
            "dark" => adw::ColorScheme::ForceDark,
            _ => adw::ColorScheme::Default,
        });
        self.css.load_from_string(&s.css());
        if let Some(column) = self.view.columns().item(TYPE as u32).and_downcast::<gtk::ColumnViewColumn>() {
            column.set_fixed_width((150.0 * s.font_size * s.zoom / settings::FONT_SIZE).round() as i32);
        }
    }

    fn change_settings(&self, change: impl FnOnce(&mut Settings)) {
        let mut next = self.settings.borrow().clone();
        change(&mut next);
        if next == *self.settings.borrow() {
            return;
        }
        self.settings.replace(next);
        self.apply_settings();
        let saved = self.settings.borrow().save();
        if let Err(e) = saved {
            self.toast(&format!("No se guardaron las preferencias: {e}"));
        }
    }

    fn zoom(&self, step: Option<f64>) {
        let value = step.map_or(1.0, |s| {
            ((self.settings.borrow().zoom + s).clamp(0.6, 2.5) * 100.0).round() / 100.0
        });
        self.change_settings(|s| s.zoom = value);
        self.toast(&format!("Zoom {} %", (value * 100.0).round()));
    }

    fn preferences(self: &Rc<Self>) -> adw::PreferencesDialog {
        let dialog = adw::PreferencesDialog::builder().title("Preferencias").build();
        let page = adw::PreferencesPage::new();
        let group = adw::PreferencesGroup::builder().title("Apariencia").build();
        let current = self.settings.borrow().clone();
        let combos: [Combo; 3] = [
            ("Tema", &THEMES, current.theme.clone(), |s| &mut s.theme),
            ("Color de acento", &ACCENTS, current.accent.clone(), |s| &mut s.accent),
            ("Densidad de filas", &DENSITIES, current.density.clone(), |s| &mut s.density),
        ];
        for (title, options, value, slot) in combos {
            let names: Vec<&str> = options.iter().map(|o| o.0).collect();
            let row = adw::ComboRow::builder()
                .title(title)
                .model(&gtk::StringList::new(&names))
                .build();
            row.set_selected(options.iter().position(|o| o.1 == value).unwrap_or(0) as u32);
            let values: Vec<&'static str> = options.iter().map(|o| o.1).collect();
            let ui = self.clone();
            row.connect_selected_notify(move |r| {
                if let Some(v) = values.get(r.selected() as usize) {
                    ui.change_settings(|s| *slot(s) = v.to_string());
                }
            });
            group.add(&row);
        }

        let font = gtk::FontDialogButton::new(Some(gtk::FontDialog::builder().title("Fuente").build()));
        font.set_valign(gtk::Align::Center);
        let mut description = pango::FontDescription::new();
        description.set_family(if current.font_family.is_empty() {
            "Adwaita Sans"
        } else {
            &current.font_family
        });
        description.set_size((current.font_size * f64::from(pango::SCALE)).round() as i32);
        font.set_font_desc(&description);
        let ui = self.clone();
        font.connect_font_desc_notify(move |b| {
            let Some(d) = b.font_desc() else { return };
            let family = settings::css_safe(d.family().as_deref().unwrap_or(""));
            let mut size = f64::from(d.size()) / f64::from(pango::SCALE);
            if d.is_size_absolute() {
                size *= 0.75;
            }
            ui.change_settings(|s| {
                s.font_family = family;
                s.font_size = if size > 0.0 {
                    size.clamp(6.0, 40.0)
                } else {
                    settings::FONT_SIZE
                };
            });
        });
        let row = adw::ActionRow::builder().title("Fuente y tamaño").build();
        row.add_suffix(&font);
        let reset = gtk::Button::builder()
            .icon_name("edit-undo-symbolic")
            .tooltip_text("Fuente del sistema")
            .valign(gtk::Align::Center)
            .build();
        reset.add_css_class("flat");
        let (ui, d) = (self.clone(), dialog.clone());
        reset.connect_clicked(move |_| {
            ui.change_settings(|s| {
                s.font_family.clear();
                s.font_size = settings::FONT_SIZE;
            });
            d.close();
        });
        row.add_suffix(&reset);
        group.add(&row);

        let zoom = adw::SpinRow::with_range(60.0, 250.0, 10.0);
        zoom.set_title("Zoom (%)");
        zoom.set_value(current.zoom * 100.0);
        let ui = self.clone();
        zoom.connect_value_notify(move |r| {
            let value = r.value().round() / 100.0;
            ui.change_settings(|s| s.zoom = value);
        });
        group.add(&zoom);
        page.add(&group);
        dialog.add(&page);
        dialog.present(Some(&self.window));
        dialog
    }
}

fn startup(app: &adw::Application) {
    if let Some(settings) = gtk::Settings::default() {
        // hinted metrics keep small text sharp, also with fractional scaling
        settings.set_gtk_font_rendering(gtk::FontRendering::Manual);
        settings.set_gtk_hint_font_metrics(true);
    }
    let accels: [(&str, &[&str]); 9] = [
        ("open", &["<Ctrl>o"]),
        ("open-folder", &["<Ctrl><Shift>o"]),
        ("save", &["<Ctrl>s"]),
        ("search", &["<Ctrl>f"]),
        ("close", &["<Ctrl>q", "<Ctrl>w"]),
        ("preferences", &["<Ctrl>comma"]),
        ("zoom-in", &["<Ctrl>plus", "<Ctrl>equal", "<Ctrl>KP_Add"]),
        ("zoom-out", &["<Ctrl>minus", "<Ctrl>KP_Subtract"]),
        ("zoom-reset", &["<Ctrl>0", "<Ctrl>KP_0"]),
    ];
    for (action, keys) in accels {
        app.set_accels_for_action(&format!("win.{action}"), keys);
    }
}

fn main() -> glib::ExitCode {
    glib::set_application_name("NBTExplorer");
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    app.connect_startup(startup);
    let current: Rc<RefCell<Option<Rc<Ui>>>> = Default::default();
    let window = move |app: &adw::Application| -> Rc<Ui> {
        let ui = current.borrow_mut().get_or_insert_with(|| Ui::new(app)).clone();
        ui.window.present();
        ui
    };
    let show = window.clone();
    app.connect_activate(move |app| {
        show(app);
    });
    app.connect_open(move |app, files, _| window(app).open_paths(files.iter().filter_map(|f| f.path()).collect()));
    app.run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nbt::{Str, Tag};

    fn pump() {
        let context = glib::MainContext::default();
        for _ in 0..200 {
            context.iteration(false);
        }
    }

    fn child(ui: &Ui, node: &Rc<Node>, name: &str) -> Rc<Node> {
        ui.load(node).unwrap();
        node.children()
            .into_iter()
            .find(|c| ui.docs.borrow_mut().name(c) == name)
            .unwrap()
    }

    /// Drives the real window: `cargo test -- --ignored` on a graphical session.
    #[test]
    #[ignore]
    fn ui_edit_and_save() {
        let dir = std::env::temp_dir().join(format!("nbtgtk-ui-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("world/region")).unwrap();
        std::env::set_var("XDG_CONFIG_HOME", dir.join("config"));
        let root = Tag::new(
            "",
            Value::Compound(vec![
                Tag::new("count", Value::Int(1)),
                Tag::new("empty", Value::List(nbt::END, vec![])),
                Tag::new(
                    "items",
                    Value::List(nbt::INT, vec![Value::Int(10), Value::Int(20), Value::Int(30)]),
                ),
                Tag {
                    name: Str::Text("nul".into()),
                    value: Value::String(Str::Text("a\0b".into())),
                },
            ]),
        );
        let payload = nbt::dumps(&root).unwrap();
        let path = dir.join("world/level.dat");
        std::fs::write(&path, nbt::compress(&payload, nbt::Packing::Gzip).unwrap()).unwrap();
        std::os::unix::fs::symlink(&path, dir.join("world/link.dat")).unwrap();
        let zipped = nbt::compress(&payload, nbt::Packing::Zlib).unwrap();
        let mut region = vec![0u8; 8192];
        region[0..4].copy_from_slice(&(2u32 << 8 | 1).to_be_bytes());
        region.extend((zipped.len() as u32 + 1).to_be_bytes());
        region.push(2);
        region.extend(&zipped);
        region.resize(12288, 0);
        std::fs::write(dir.join("world/region/r.0.0.mca"), &region).unwrap();

        adw::init().unwrap();
        let app = adw::Application::builder()
            .application_id("io.github.nbtexplorer.GtkTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        startup(&app);
        let ui = Ui::new(&app);
        ui.window.present();
        ui.open_paths(vec![dir.join("world")]);
        pump();
        let world = tree::nodes(&ui.roots).remove(0);
        let level = child(&ui, &world, "level.dat");
        let link = child(&ui, &world, "link.dat");
        ui.load(&link).unwrap();

        // search reaches an unloaded value and the next match
        ui.search_entry.set_text("30");
        ui.find_next();
        pump();
        let first = ui.selected().unwrap();
        assert_eq!(ui.docs.borrow_mut().name(&first), "[2]");

        let count = child(&ui, &level, "count");
        assert!(ui.set_value(&count, "99999999999").is_err());
        assert!(!ui.docs.borrow().dirty());
        ui.set_value(&count, "42").unwrap();
        assert!(level.dirty.get() && world.dirty.get() && ui.banner.is_revealed());
        assert!(ui.rename(&count, "items").is_err());
        ui.rename(&count, "total").unwrap();
        let empty = child(&ui, &level, "empty");
        ui.add_child(&empty, nbt::SHORT, "").unwrap();
        let second = ui.add_child(&empty, nbt::STRING, "").unwrap();
        assert_eq!(second.kind, Kind::Tag(nbt::SHORT));
        let items = child(&ui, &level, "items");
        let one = child(&ui, &items, "[0]");
        let last = child(&ui, &items, "[2]");
        ui.delete(&one).unwrap();
        assert_eq!(ui.docs.borrow_mut().name(&last), "[1]");
        ui.set_value(&last, "31").unwrap();
        let nul = child(&ui, &level, "nul");
        ui.set_value(&nul, "a␀c").unwrap();
        // the symlinked view of the same file was rebuilt, not duplicated
        assert_eq!(ui.docs.borrow().0.len(), 2); // level.dat once, plus the region found by search
        child(&ui, &link, "total");

        let region_dir = child(&ui, &world, "region");
        let mca = child(&ui, &region_dir, "r.0.0.mca");
        ui.load(&mca).unwrap();
        let chunk = mca.children().remove(0);
        ui.add_child(&chunk, nbt::BYTE, "added").unwrap();
        ui.reveal(&child(&ui, &chunk, "added"));
        pump();
        assert!(ui.save());
        assert!(!ui.docs.borrow().dirty() && !world.dirty.get() && !chunk.dirty.get());

        let saved = nbt::NbtFile::open(&path).unwrap();
        assert_eq!(saved.packing, nbt::Packing::Gzip);
        let Value::Compound(tags) = &saved.root.value else { panic!() };
        assert_eq!(tags[0], Tag::new("total", Value::Int(42)));
        assert_eq!(tags[1].value, Value::List(nbt::SHORT, vec![Value::Short(0), Value::Short(0)]));
        assert_eq!(tags[2].value, Value::List(nbt::INT, vec![Value::Int(20), Value::Int(31)]));
        assert_eq!(tags[3].value, Value::String(Str::Text("a\0c".into())));
        assert!(path.with_extension("dat.bak").exists());
        let mut r = nbt::Region::open(&dir.join("world/region/r.0.0.mca")).unwrap();
        let Value::Compound(tags) = &r.load(0).unwrap().value else {
            panic!()
        };
        assert_eq!(tags.last().unwrap().value, Value::Byte(0));

        // every dialog opens
        ui.reveal(&child(&ui, &level, "total"));
        for open in [Ui::edit_dialog, Ui::rename_dialog, Ui::delete_dialog] {
            open(&ui);
            pump();
        }
        ui.reveal(&items);
        ui.add_dialog();
        ui.preferences();
        ui.zoom(Some(0.3));
        pump();
        // unsaved changes block closing
        ui.set_value(&last, "32").unwrap();
        ui.window.close();
        pump();
        assert!(ui.window.is_visible());
        ui.window.destroy();
        pump();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
