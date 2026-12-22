use std::collections::HashMap;
use std::collections::VecDeque;

use super::FatFile;
use super::names::{self, Aliases, Kind, ShortName};
use crate::Error;

const ATTR_VOLUME: u8 = 0x08;
const ATTR_DIR: u8 = 0x10;
const ATTR_ARCHIVE: u8 = 0x20;
const MAX_DIR_ENTRIES: usize = 65_536;

enum NodeKind {
    Dir { children: Vec<usize>, lookup: HashMap<String, usize> },
    File { index: usize },
}

struct Node {
    name: String,
    parent: usize,
    kind: NodeKind,
}

pub(super) struct Tree {
    nodes: Vec<Node>,
}

fn refuse(path: &str, why: impl std::fmt::Display) -> Error {
    Error::Image(format!("Cannot put \"{path}\" on a FAT32 drive: {why}."))
}

fn components(path: &str) -> Result<Vec<&str>, Error> {
    let trimmed = path.strip_prefix('/').unwrap_or(path);
    let trimmed = trimmed.strip_suffix('/').unwrap_or(trimmed);
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    for p in &parts {
        names::check(p).map_err(|why| refuse(path, why))?;
    }
    Ok(parts)
}

impl Tree {
    pub(super) fn build(dirs: &[String], files: &[FatFile]) -> Result<Tree, Error> {
        let mut t = Tree {
            nodes: vec![Node {
                name: String::new(),
                parent: 0,
                kind: NodeKind::Dir { children: Vec::new(), lookup: HashMap::new() },
            }],
        };
        for d in dirs {
            let parts = components(d)?;
            t.ensure_dir(d, &parts)?;
        }
        for (index, f) in files.iter().enumerate() {
            let path = f.path.as_str();
            let parts = components(path)?;
            let Some((name, parents)) = parts.split_last().filter(|_| !path.ends_with('/')) else {
                return Err(refuse(path, "a file needs a name"));
            };
            let dir = t.ensure_dir(path, parents)?;
            t.add(dir, name, NodeKind::File { index }, path)?;
        }
        Ok(t)
    }

    fn add(&mut self, dir: usize, name: &str, kind: NodeKind, path: &str) -> Result<usize, Error> {
        let key = names::fold(name);
        let id = self.nodes.len();
        let NodeKind::Dir { lookup, .. } = &self.nodes[dir].kind else { unreachable!() };
        if let Some(&other) = lookup.get(&key) {
            let what = if matches!(self.nodes[other].kind, NodeKind::Dir { .. }) { "folder" } else { "file" };
            if self.nodes[other].name == name {
                return Err(refuse(path, format!("a {what} with this name is already listed")));
            }
            return Err(refuse(
                path,
                format!(
                    "a {what} named \"{}\" already exists there and FAT32 names ignore case",
                    self.nodes[other].name
                ),
            ));
        }
        let NodeKind::Dir { children, lookup } = &mut self.nodes[dir].kind else { unreachable!() };
        lookup.insert(key, id);
        children.push(id);
        self.nodes.push(Node { name: name.to_string(), parent: dir, kind });
        Ok(id)
    }

    fn ensure_dir(&mut self, path: &str, parts: &[&str]) -> Result<usize, Error> {
        let mut cur = 0;
        for part in parts {
            let NodeKind::Dir { lookup, .. } = &self.nodes[cur].kind else { unreachable!() };
            match lookup.get(&names::fold(part)).copied() {
                Some(next) => {
                    let node = &self.nodes[next];
                    if !matches!(node.kind, NodeKind::Dir { .. }) {
                        return Err(refuse(path, format!("\"{}\" is a file, not a folder", node.name)));
                    }
                    if node.name != *part {
                        return Err(refuse(
                            path,
                            format!("the folder is also spelled \"{}\" and FAT32 names ignore case", node.name),
                        ));
                    }
                    cur = next;
                }
                None => {
                    cur = self.add(cur, part, NodeKind::Dir { children: Vec::new(), lookup: HashMap::new() }, path)?;
                }
            }
        }
        Ok(cur)
    }

    fn path_of(&self, id: usize) -> String {
        let mut parts = Vec::new();
        let mut cur = id;
        while cur != 0 {
            parts.push(self.nodes[cur].name.as_str());
            cur = self.nodes[cur].parent;
        }
        parts.reverse();
        parts.join("/")
    }
}

#[derive(Clone, Copy)]
pub(super) struct Stamp {
    pub date: u16,
    pub time: u16,
}

struct Named {
    short: ShortName,
    case: u8,
    long: bool,
}

pub(super) struct PlacedFile {
    pub index: usize,
    pub size: u64,
    pub cluster: u32,
    pub clusters: u32,
}

pub(super) struct Placement {
    pub dir_bytes: Vec<u8>,
    pub files: Vec<PlacedFile>,
    pub ends: Vec<u32>,
    pub next_free: u32,
}

fn entry(short: &ShortName, attr: u8, case: u8, cluster: u32, size: u32, stamp: Stamp) -> [u8; 32] {
    let mut e = [0u8; 32];
    e[..11].copy_from_slice(short);
    e[11] = attr;
    e[12] = case;
    e[14..16].copy_from_slice(&stamp.time.to_le_bytes());
    e[16..18].copy_from_slice(&stamp.date.to_le_bytes());
    e[18..20].copy_from_slice(&stamp.date.to_le_bytes());
    e[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    e[22..24].copy_from_slice(&stamp.time.to_le_bytes());
    e[24..26].copy_from_slice(&stamp.date.to_le_bytes());
    e[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
    e[28..32].copy_from_slice(&size.to_le_bytes());
    e
}

impl Tree {
    fn children(&self, id: usize) -> &[usize] {
        match &self.nodes[id].kind {
            NodeKind::Dir { children, .. } => children,
            NodeKind::File { .. } => &[],
        }
    }

    fn name_children(&self, dir: usize) -> Result<Vec<(usize, Named)>, Error> {
        let kids = self.children(dir);
        let mut aliases = Aliases::default();
        let mut out: Vec<Option<Named>> = Vec::with_capacity(kids.len());
        for &id in kids {
            out.push(match names::classify(&self.nodes[id].name) {
                Kind::Plain { short, case } => {
                    aliases.reserve(short);
                    Some(Named { short, case, long: false })
                }
                Kind::Mixed { short } => {
                    aliases.reserve(short);
                    Some(Named { short, case: 0, long: true })
                }
                Kind::Long => None,
            });
        }
        let mut named = Vec::with_capacity(kids.len());
        for (&id, n) in kids.iter().zip(out) {
            let n = match n {
                Some(n) => n,
                None => {
                    let short = aliases.alias(&self.nodes[id].name).ok_or_else(|| {
                        refuse(&self.path_of(id), "too many names in that folder share the same short-name prefix")
                    })?;
                    Named { short, case: 0, long: true }
                }
            };
            named.push((id, n));
        }
        Ok(named)
    }

    pub(super) fn place(
        &self,
        sizes: &[u64],
        cluster_size: u32,
        label: Option<&ShortName>,
        stamp: Stamp,
    ) -> Result<Placement, Error> {
        let cs = cluster_size as u64;
        let mut order = Vec::new();
        let mut queue = VecDeque::from([0usize]);
        while let Some(d) = queue.pop_front() {
            order.push(d);
            for &c in self.children(d) {
                if matches!(self.nodes[c].kind, NodeKind::Dir { .. }) {
                    queue.push_back(c);
                }
            }
        }
        let mut named = Vec::with_capacity(order.len());
        let mut first = HashMap::with_capacity(order.len());
        let mut next: u64 = 2;
        let mut ends = Vec::new();
        for &d in &order {
            let kids = self.name_children(d)?;
            let mut count = if d == 0 { label.is_some() as usize } else { 2 };
            for (id, n) in &kids {
                count += 1 + if n.long { names::lfn_count(&self.nodes[*id].name) } else { 0 };
            }
            if count > MAX_DIR_ENTRIES {
                let shown = if d == 0 { "/".to_string() } else { self.path_of(d) };
                return Err(refuse(
                    &shown,
                    format!("the folder needs {count} directory entries and FAT32 allows {MAX_DIR_ENTRIES}"),
                ));
            }
            let clusters = ((count as u64 * 32).div_ceil(cs)).max(1);
            first.insert(d, (next as u32, clusters as u32));
            next += clusters;
            ends.push((next - 1) as u32);
            named.push(kids);
        }
        let dir_end = next;
        let mut file_cluster = vec![0u32; sizes.len()];
        let mut files = Vec::new();
        for (index, &size) in sizes.iter().enumerate() {
            if size == 0 {
                continue;
            }
            let clusters = size.div_ceil(cs);
            if next + clusters > u32::MAX as u64 {
                return Err(Error::Image("The files need more clusters than FAT32 can address.".into()));
            }
            file_cluster[index] = next as u32;
            files.push(PlacedFile { index, size, cluster: next as u32, clusters: clusters as u32 });
            next += clusters;
            ends.push((next - 1) as u32);
        }
        let mut dir_bytes = Vec::with_capacity((dir_end - 2) as usize * cluster_size as usize);
        for (&d, kids) in order.iter().zip(&named) {
            let start = dir_bytes.len();
            let (own, clusters) = first[&d];
            if d == 0 {
                if let Some(l) = label {
                    dir_bytes.extend_from_slice(&entry(l, ATTR_VOLUME, 0, 0, 0, stamp));
                }
            } else {
                let parent = self.nodes[d].parent;
                let up = if parent == 0 { 0 } else { first[&parent].0 };
                dir_bytes.extend_from_slice(&entry(b".          ", ATTR_DIR, 0, own, 0, stamp));
                dir_bytes.extend_from_slice(&entry(b"..         ", ATTR_DIR, 0, up, 0, stamp));
            }
            for (id, n) in kids {
                let node = &self.nodes[*id];
                if n.long {
                    names::push_lfn(&mut dir_bytes, &node.name, &n.short);
                }
                let e = match node.kind {
                    NodeKind::Dir { .. } => entry(&n.short, ATTR_DIR, n.case, first[id].0, 0, stamp),
                    NodeKind::File { index } => {
                        entry(&n.short, ATTR_ARCHIVE, n.case, file_cluster[index], sizes[index] as u32, stamp)
                    }
                };
                dir_bytes.extend_from_slice(&e);
            }
            dir_bytes.resize(start + clusters as usize * cluster_size as usize, 0);
        }
        Ok(Placement { dir_bytes, files, ends, next_free: next as u32 })
    }
}
