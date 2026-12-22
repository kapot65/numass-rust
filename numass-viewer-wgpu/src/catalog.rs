use crate::{action_button, source::Source};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use iced::widget::{
    button, checkbox, column, container, row, scrollable, text, text_input, tooltip,
};
use iced::{Element, Fill, Task};
use iced_cube::tree::{self, Event};
use numass_processing::{error::NumassError, storage::FSRepr};

#[derive(Debug, Clone)]
pub enum Message {
    Tree(Event<usize>),
    Inspect(usize),
    Filter(String),
    SelectVisible,
    Deselect,
    Listed(usize, Result<FSRepr, NumassError>),
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Entry {
    Folder(PathBuf),
    File(PathBuf),
    Failed(String),
}

impl Entry {
    fn from_listing(item: Result<FSRepr, NumassError>) -> Self {
        match item {
            Ok(FSRepr::Directory { path, .. }) => Self::Folder(path),
            Ok(FSRepr::File { path, .. }) => Self::File(path),
            Err(err) => Self::Failed(err.to_string()),
        }
    }

    fn node(&self, id: usize) -> tree::Node<usize> {
        match self {
            Self::Folder(path) => tree::node(id, label(path)).folder().lazy(),
            Self::File(path) => tree::node(id, label(path)).file(),
            Self::Failed(err) => tree::node(id, format!("Error: {err}")).disabled(true),
        }
    }
}

#[derive(Default)]
struct BranchState {
    expanded: Vec<usize>,
    loading: Vec<usize>,
    checked: Vec<usize>,
}

pub struct Catalog {
    pub source: Source,
    tree: tree::State<usize>,
    filter: String,
    pub selection_revision: u64,
    // Stable IDs within one catalog. The parent scopes task messages to that instance.
    entries: HashMap<usize, Entry>,
    next_id: usize,
    warning: Option<String>,
}

fn label(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        return "/".into();
    }
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

impl Catalog {
    pub fn new(root: PathBuf, source: Source) -> (Self, Task<Message>) {
        let node = tree::node(0, label(&root)).folder().lazy();
        let mut catalog = Self {
            source,
            tree: tree::State::new([node]).with_mode(tree::Mode::Checkbox),
            entries: HashMap::from([(0, Entry::Folder(root))]),
            next_id: 1,
            warning: None,
            filter: String::new(),
            selection_revision: 0,
        };
        let load = catalog.update(Message::Tree(Event::Expand(0)));
        (catalog, load)
    }

    fn list(&self, id: usize, path: &Path) -> Task<Message> {
        Task::perform(self.source.clone().list(path.to_owned()), move |result| {
            Message::Listed(id, result)
        })
    }

    pub fn reload(&mut self, root: &Path) -> Task<Message> {
        self.warning = None;
        Task::batch(self.entries.iter().filter_map(|(&id, entry)| match entry {
            _ if id == 0 => Some(self.list(id, root)),
            Entry::Folder(path) if self.tree.is_loaded(id) || self.tree.is_loading(id) => {
                Some(self.list(id, path))
            }
            _ => None,
        }))
    }

    pub fn update(&mut self, msg: Message) -> Task<Message> {
        match msg {
            Message::Inspect(_) => {} // Handled by the parent, not a batch selection change.
            Message::Filter(filter) => self.filter = filter,
            Message::Deselect => {
                self.clear();
                self.selection_revision += 1;
            }
            Message::SelectVisible => {
                self.select_visible();
                self.selection_revision += 1;
            }
            // In checkbox mode Press would also toggle the file. Activate only highlights it.
            Message::Tree(Event::Press(id, _)) if self.file_path(id).is_some() => {
                self.tree.update(Event::Activate(id));
            }
            Message::Tree(event) => match self.tree.update(event) {
                Some(tree::Output::Load(ids)) => {
                    return Task::batch(ids.into_iter().filter_map(|id| {
                        let Entry::Folder(path) = &self.entries[&id] else {
                            return None;
                        };
                        Some(self.list(id, path))
                    }));
                }
                Some(tree::Output::Checked(_)) => self.selection_revision += 1,
                Some(tree::Output::Activated(id)) if self.file_path(id).is_none() => {
                    return self.update(Message::Tree(Event::Toggle(id)));
                }
                _ => {}
            },
            Message::Listed(id, result) => {
                if !self.entries.contains_key(&id) {
                    return Task::none(); // Parent refresh already removed this branch.
                }
                match result {
                    Err(NumassError::Load(numass_processing::error::LoadPointError::Io(error)))
                        if id == 0 && error.kind() == std::io::ErrorKind::NotFound =>
                    {
                        self.replace_root(Entry::Failed(error.to_string()));
                    }
                    Err(error) if self.tree.is_loaded(id) => {
                        self.warning = Some(format!("Cannot refresh: {error}"));
                    }
                    Ok(FSRepr::Directory { path, children, .. }) => {
                        if id == 0 && !matches!(self.entries[&0], Entry::Folder(_)) {
                            self.replace_root(Entry::Folder(path));
                            self.tree.update(Event::Expand(0));
                        }
                        self.receive(id, children);
                    }
                    other if id == 0 => self.replace_root(Entry::from_listing(other)),
                    other => self.receive(id, vec![other]),
                }
            }
        }
        Task::none()
    }

    fn replace_root(&mut self, entry: Entry) {
        if self.entries[&0] == entry {
            return;
        }
        let checked = self.tree.is_loading(0) && self.is_checked(0);
        self.tree = tree::State::new([entry.node(0)]).with_mode(tree::Mode::Checkbox);
        self.entries = HashMap::from([(0, entry)]);
        self.tree.update(Event::Check(0, checked));
    }

    fn receive(&mut self, id: usize, children: Vec<Result<FSRepr, NumassError>>) {
        let refresh = self.tree.is_loaded(id);
        if refresh && let Some(error) = children.iter().find_map(|item| item.as_ref().err()) {
            // An incomplete listing is not evidence that a file disappeared.
            self.warning = Some(format!("Incomplete listing: {error}"));
            return;
        }
        let mut old: HashMap<_, _> = self
            .tree
            .children(id)
            .iter()
            .map(|&child| (self.entries[&child].clone(), child))
            .collect();
        let mut ids = Vec::with_capacity(children.len());
        let mut changed = !refresh;
        for entry in children.into_iter().map(Entry::from_listing) {
            ids.push(old.remove(&entry).unwrap_or_else(|| {
                changed = true;
                let next = self.next_id;
                self.next_id += 1;
                self.entries.insert(next, entry);
                next
            }));
        }
        if !changed && old.is_empty() {
            return;
        }
        // Received replaces the full subtree in iced-cube, even for unchanged folders.
        let mut state = BranchState::default();
        let mut nodes: Vec<_> = ids
            .into_iter()
            .map(|child| self.branch(child, &mut state))
            .collect();
        nodes.sort_by(|a, b| natord::compare(&a.label, &b.label));
        if refresh {
            self.tree.update(Event::Check(id, false));
        }
        self.tree
            .update(Event::Received(vec![tree::loaded(id, nodes)]));
        if !old.is_empty() {
            self.entries.retain(|key, _| self.tree.node(*key).is_some());
        }
        for child in state.loading {
            self.tree.set_loading(child);
        }
        for child in state.expanded {
            self.tree.update(Event::Expand(child));
        }
        for child in state.checked {
            if !self.is_checked(child) {
                self.tree.update(Event::Check(child, true));
            }
        }
    }

    fn branch(&self, id: usize, state: &mut BranchState) -> tree::Node<usize> {
        let node = self.entries[&id].node(id);
        if self.is_checked(id) {
            state.checked.push(id);
        }
        if self.tree.is_expanded(id) {
            state.expanded.push(id);
        }
        if self.tree.is_loading(id) {
            state.loading.push(id);
        }
        if matches!(self.entries[&id], Entry::Folder(_)) && self.tree.is_loaded(id) {
            node.children(
                self.tree
                    .children(id)
                    .iter()
                    .map(|&child| self.branch(child, state)),
            )
        } else {
            node
        }
    }

    pub fn file_path(&self, id: usize) -> Option<&Path> {
        match self.entries.get(&id)? {
            Entry::File(path) => Some(path),
            _ => None,
        }
    }

    fn matching_file(&self, id: usize) -> Option<&Path> {
        self.file_path(id)
            .filter(|path| self.filter.is_empty() || path.to_string_lossy().contains(&self.filter))
    }

    fn select_visible(&mut self) {
        for id in self.tree.visible() {
            if self.tree.check_state(id).is_checked() {
                continue;
            }
            // Each Check walks the tree. Check a whole folder at once only when
            // every child is a visible matching file (never a lazy subfolder).
            let children = self.tree.children(id);
            let whole_folder = self.tree.is_expanded(id)
                && !children.is_empty()
                && children
                    .iter()
                    .all(|&child| self.matching_file(child).is_some());
            if whole_folder || self.matching_file(id).is_some() {
                self.tree.update(Event::Check(id, true));
            }
        }
    }

    fn inspect_target(&self, can_inspect: bool) -> Option<(usize, &Path)> {
        let id = self.tree.highlighted().filter(|_| can_inspect)?;
        Some((id, self.matching_file(id)?))
    }

    pub fn view(&self, can_inspect: bool) -> Element<'_, Message> {
        let target = self.inspect_target(can_inspect);
        let hint: Element<'_, Message> = match target {
            Some((_, path)) => tooltip(
                container(text(label(path)).size(13).wrapping(text::Wrapping::None))
                    .width(Fill)
                    .clip(true),
                text(path.to_string_lossy()),
                tooltip::Position::Bottom,
            )
            .into(),
            None if can_inspect => text("Select a file name").size(13).into(),
            None => text("Batch running").size(13).into(),
        };
        let content: Element<'_, Message> = if self.filter.is_empty() {
            tree::tree(&self.tree)
                .height(Fill)
                .guides(true)
                .on_event(Message::Tree)
                .into()
        } else {
            // A flat projection keeps the tree's expansion and in-flight loads intact.
            let mut matches = self
                .tree
                .visible()
                .into_iter()
                .filter_map(|id| {
                    let path = self.matching_file(id)?;
                    Some(
                        row![
                            checkbox(self.is_checked(id))
                                .on_toggle(move |checked| Message::Tree(Event::Check(id, checked))),
                            action_button(path.to_string_lossy())
                                .style(button::text)
                                .width(Fill)
                                .on_press(Message::Tree(Event::Activate(id))),
                        ]
                        .align_y(iced::Center)
                        .into(),
                    )
                })
                .peekable();
            if matches.peek().is_none() {
                text("No matching visible files").into()
            } else {
                scrollable(column(matches).spacing(6)).height(Fill).into()
            }
        };
        column![
            self.warning
                .as_deref()
                .map(|warning| text(warning).size(13)),
            text_input("Filter visible paths", &self.filter).on_input(Message::Filter),
            row![
                action_button("Select visible").on_press(Message::SelectVisible),
                action_button("Deselect all").on_press(Message::Deselect),
            ]
            .spacing(6),
            row![
                action_button("Inspect").on_press_maybe(target.map(|(id, _)| Message::Inspect(id))),
                hint,
            ]
            .spacing(6)
            .align_y(iced::Center),
            content,
        ]
        .spacing(6)
        .into()
    }

    pub fn contains_file(&self, id: usize, path: &Path) -> bool {
        self.file_path(id) == Some(path)
    }

    pub fn is_checked(&self, id: usize) -> bool {
        self.tree.check_state(id).is_checked()
    }

    #[cfg(test)]
    pub fn selected(&self) -> Vec<PathBuf> {
        self.selected_files()
            .into_iter()
            .map(|(_, path)| path)
            .collect()
    }

    pub fn selected_files(&self) -> Vec<(usize, PathBuf)> {
        self.tree
            .checked()
            .into_iter()
            .filter_map(|id| Some((id, self.file_path(id)?.to_owned())))
            .collect()
    }

    /// Clear checks, including collapsed folders, without discarding loaded listings.
    fn clear(&mut self) {
        self.tree.update(Event::Check(0, false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn file(path: &str) -> FSRepr {
        FSRepr::File {
            path: path.into(),
            modified: SystemTime::UNIX_EPOCH,
        }
    }

    fn listing(path: &str, children: Vec<Result<FSRepr, NumassError>>) -> FSRepr {
        FSRepr::Directory {
            path: path.into(),
            children,
            modified: SystemTime::UNIX_EPOCH,
            load_state: Default::default(),
        }
    }

    #[test]
    fn inspection_resolves_files_independently_of_batch_checks() {
        let (mut catalog, _) = Catalog::new(PathBuf::new(), Source::default());
        let _ = catalog.update(Message::Listed(
            0,
            Ok(listing("", vec![Ok(file("a.df")), Ok(file("b.df"))])),
        ));
        let _ = catalog.update(Message::Tree(Event::Check(1, true)));
        let revision = catalog.selection_revision;

        assert_eq!(catalog.file_path(0), None);
        assert_eq!(catalog.file_path(1), Some(Path::new("a.df")));
        assert_eq!(catalog.file_path(2), Some(Path::new("b.df")));
        assert_eq!(catalog.file_path(3), None);
        assert_eq!(catalog.update(Message::Inspect(2)).units(), 0);
        assert_eq!(catalog.selected(), [PathBuf::from("a.df")]);
        assert_eq!(catalog.selection_revision, revision);
    }

    #[test]
    fn pressing_a_file_targets_inspection_without_checking_it() {
        let (mut catalog, _) = Catalog::new(PathBuf::new(), Source::default());
        let _ = catalog.update(Message::Listed(0, Ok(listing("", vec![Ok(file("p.df"))]))));
        let _ = catalog.update(Message::Tree(Event::Focus(true)));
        assert_eq!(catalog.inspect_target(true), None); // Root folder.

        let press = Event::Press(1, iced::keyboard::Modifiers::empty());
        let _ = catalog.update(Message::Tree(press));
        assert_eq!(catalog.inspect_target(true), Some((1, Path::new("p.df"))));
        assert_eq!(catalog.inspect_target(false), None);
        assert!(!catalog.is_checked(1));
        assert_eq!(catalog.selection_revision, 0);

        let _ = catalog.update(Message::Filter("other".into()));
        assert_eq!(catalog.inspect_target(true), None);
        assert_eq!(catalog.file_path(1), Some(Path::new("p.df")));
    }

    #[test]
    fn points_are_checked_in_natural_tree_order() {
        let (mut catalog, _) = Catalog::new(PathBuf::new(), Source::default());
        let files = ["p100(30s)", "p10(30s)", "p2(30s)", "p1(30s)"];
        let _ = catalog.update(Message::Listed(
            0,
            Ok(listing("", files.map(|s| Ok(file(s))).into())),
        ));
        let _ = catalog.update(Message::SelectVisible);
        assert_eq!(
            catalog.selected(),
            ["p1(30s)", "p2(30s)", "p10(30s)", "p100(30s)"].map(PathBuf::from)
        );
    }

    #[test]
    fn file_or_failed_root_replaces_the_loading_folder() {
        assert_eq!(label(Path::new("")), "/");
        let (mut catalog, _) = Catalog::new("point.df".into(), Source::default());
        let _ = catalog.update(Message::Listed(0, Ok(file("point.df"))));
        assert_eq!(catalog.tree.visible(), [0]);
        let _ = catalog.update(Message::SelectVisible);
        assert_eq!(catalog.selected(), [PathBuf::from("point.df")]);

        let (mut catalog, _) = Catalog::new(PathBuf::new(), Source::default());
        let _ = catalog.update(Message::Listed(0, Err(NumassError::Data("offline".into()))));
        let root = catalog.tree.node(0).unwrap();
        assert!(root.disabled && root.label.contains("offline"));
        assert_eq!(catalog.file_path(0), None);
        let _ = catalog.update(Message::SelectVisible);
        assert!(catalog.selected().is_empty());
    }

    #[test]
    fn select_visible_respects_filter_and_collapsed_branches() {
        let (mut catalog, _) = Catalog::new("data".into(), Source::default());
        let _ = catalog.update(Message::Listed(
            0,
            Ok(listing(
                "data",
                vec![
                    Ok(FSRepr::new("data/run".into())),
                    Ok(file("data/point.df")),
                    Ok(file("data/meta.df")),
                ],
            )),
        ));
        let _ = catalog.update(Message::Tree(Event::Expand(1)));
        let _ = catalog.update(Message::Tree(Event::Collapse(1)));
        let _ = catalog.update(Message::Listed(
            1,
            Ok(listing("data/run", vec![Ok(file("data/run/point.df"))])),
        ));
        let _ = catalog.update(Message::Filter("point".into()));
        let _ = catalog.update(Message::SelectVisible);
        assert_eq!(catalog.selected(), [PathBuf::from("data/point.df")]);
        let _ = catalog.update(Message::Filter(String::new()));
        assert_eq!(catalog.update(Message::Tree(Event::Expand(1))).units(), 0);
        let _ = catalog.update(Message::SelectVisible);
        assert_eq!(
            catalog.selected(),
            ["data/meta.df", "data/point.df", "data/run/point.df"].map(PathBuf::from)
        );
        let _ = catalog.update(Message::Tree(Event::Collapse(1)));
        let _ = catalog.update(Message::Deselect);
        assert!(catalog.selected().is_empty());
    }

    #[test]
    fn reload_reconciles_loaded_branches_by_path_even_when_collapsed() {
        let (mut catalog, _) = Catalog::new("data".into(), Source::default());
        let folder = || Ok(FSRepr::new("data/set".into()));
        let _ = catalog.update(Message::Listed(0, Ok(listing("data", vec![folder()]))));
        let _ = catalog.update(Message::Tree(Event::Expand(1)));
        let _ = catalog.update(Message::Listed(
            1,
            Ok(listing(
                "data/set",
                vec![Ok(file("data/set/p2")), Ok(file("data/set/p3"))],
            )),
        ));
        let _ = catalog.update(Message::SelectVisible);
        let _ = catalog.update(Message::Filter("p2".into()));
        let _ = catalog.update(Message::Listed(
            0,
            Ok(listing("data", vec![Ok(file("data/new")), folder()])),
        ));
        assert_eq!(catalog.tree.visible().len(), 5);
        assert!(catalog.tree.is_expanded(1));
        assert_eq!(catalog.selected().len(), 2);
        let _ = catalog.update(Message::Tree(Event::Collapse(1)));
        assert_eq!(catalog.reload(Path::new("data")).units(), 2);
        let _ = catalog.update(Message::Listed(
            1,
            Ok(listing(
                "data/set",
                vec![Ok(file("data/set/p10")), Ok(file("data/set/p2"))],
            )),
        ));
        assert!(!catalog.tree.is_expanded(1));
        assert_eq!(catalog.filter, "p2");
        assert_eq!(
            catalog.selected_files(),
            [(2, PathBuf::from("data/set/p2"))]
        );
        let _ = catalog.update(Message::Filter(String::new()));
        let _ = catalog.update(Message::Tree(Event::Expand(1)));
        let _ = catalog.update(Message::SelectVisible);
        assert_eq!(
            catalog.selected(),
            ["data/new", "data/set/p2", "data/set/p10"].map(PathBuf::from)
        );
    }

    #[test]
    fn checked_folder_inherits_lazy_files_but_not_failed_entries() {
        let (mut catalog, load) = Catalog::new(PathBuf::new(), Source::default());
        assert_eq!(load.units(), 1);
        let _ = catalog.update(Message::Listed(
            0,
            Ok(listing("", vec![Ok(FSRepr::new("run".into()))])),
        ));
        let _ = catalog.update(Message::Tree(Event::Check(1, true)));
        assert!(catalog.selected().is_empty());
        assert_eq!(catalog.update(Message::Tree(Event::Expand(1))).units(), 1);
        assert_eq!(catalog.update(Message::Tree(Event::Expand(1))).units(), 0);
        let _ = catalog.update(Message::Listed(
            1,
            Ok(listing(
                "run",
                vec![
                    Ok(file("run/point.df")),
                    Err(NumassError::Data("bad entry".into())),
                ],
            )),
        ));
        assert_eq!(catalog.selected(), [PathBuf::from("run/point.df")]);
        catalog.clear();
        assert!(catalog.selected().is_empty());
    }
}
