use crate::source::Source;
use std::path::{Path, PathBuf};

use iced::widget::{button, checkbox, column, row, scrollable, text, text_input};
use iced::{Element, Fill, Task};
use iced_cube::tree::{self, Event};
use numass_processing::{error::NumassError, storage::FSRepr};

#[derive(Debug, Clone)]
pub enum Message {
    Tree(Event<usize>),
    Filter(String),
    SelectVisible,
    Deselect,
    Listed(usize, Result<FSRepr, NumassError>),
}

enum Entry {
    Folder(PathBuf),
    File(PathBuf),
    Failed,
}

pub struct Catalog {
    pub source: Source,
    tree: tree::State<usize>,
    filter: String,
    // Stable IDs within one catalog. The parent scopes task messages to that instance.
    entries: Vec<Entry>,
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
            entries: vec![Entry::Folder(root)],
            filter: String::new(),
        };
        let load = catalog.update(Message::Tree(Event::Expand(0)));
        (catalog, load)
    }

    pub fn update(&mut self, msg: Message) -> Task<Message> {
        match msg {
            Message::Filter(filter) => self.filter = filter,
            Message::Deselect => self.clear(),
            Message::SelectVisible => self.select_visible(),
            Message::Tree(event) => match self.tree.update(event) {
                Some(tree::Output::Load(ids)) => {
                    return Task::batch(ids.into_iter().filter_map(|id| {
                        let Entry::Folder(path) = &self.entries[id] else {
                            return None;
                        };
                        Some(Task::perform(
                            self.source.clone().list(path.clone()),
                            move |result| Message::Listed(id, result),
                        ))
                    }));
                }
                Some(tree::Output::Activated(id)) => {
                    return self.update(Message::Tree(Event::Toggle(id)));
                }
                _ => {}
            },
            Message::Listed(id, result) => {
                if !self.tree.is_loading(id) {
                    return Task::none();
                }
                let children = match result {
                    Ok(FSRepr::Directory { children, .. }) => children,
                    other if id == 0 => {
                        let checked = self.tree.check_state(id).is_checked();
                        self.entries.clear();
                        self.tree =
                            tree::State::new([self.add(other)]).with_mode(tree::Mode::Checkbox);
                        self.tree.update(Event::Check(id, checked));
                        return Task::none();
                    }
                    other => vec![other],
                };
                let mut nodes: Vec<_> = children.into_iter().map(|child| self.add(child)).collect();
                nodes.sort_by(|a, b| a.label.cmp(&b.label));
                self.tree
                    .update(Event::Received(vec![tree::loaded(id, nodes)]));
            }
        }
        Task::none()
    }

    fn add(&mut self, child: Result<FSRepr, NumassError>) -> tree::Node<usize> {
        let id = self.entries.len();
        match child {
            Ok(FSRepr::File { path, .. }) => {
                let node = tree::node(id, label(&path)).file();
                self.entries.push(Entry::File(path));
                node
            }
            Ok(FSRepr::Directory { path, .. }) => {
                let node = tree::node(id, label(&path)).folder().lazy();
                self.entries.push(Entry::Folder(path));
                node
            }
            Err(err) => {
                self.entries.push(Entry::Failed);
                tree::node(id, format!("Error: {err}")).disabled(true)
            }
        }
    }

    fn matching_file(&self, id: usize) -> Option<&Path> {
        match &self.entries[id] {
            Entry::File(path)
                if self.filter.is_empty() || path.to_string_lossy().contains(&self.filter) =>
            {
                Some(path)
            }
            _ => None,
        }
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

    pub fn view(&self) -> Element<'_, Message> {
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
                        checkbox(self.tree.check_state(id).is_checked())
                            .label(path.to_string_lossy())
                            .on_toggle(move |checked| Message::Tree(Event::Check(id, checked)))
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
            text_input("Filter visible paths", &self.filter).on_input(Message::Filter),
            row![
                button("Select visible").on_press(Message::SelectVisible),
                button("Deselect all").on_press(Message::Deselect),
            ]
            .spacing(6),
            content,
        ]
        .spacing(6)
        .into()
    }

    pub fn selected(&self) -> Vec<PathBuf> {
        self.tree
            .checked()
            .into_iter()
            .filter_map(|id| match &self.entries[id] {
                Entry::File(path) => Some(path.clone()),
                _ => None,
            })
            .collect()
    }

    /// Clear checks, including collapsed folders, without discarding loaded listings.
    pub fn clear(&mut self) {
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
