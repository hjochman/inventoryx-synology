// InventoryX — compact in-memory file index.
// GPL-3.0-or-later.

use crate::kinds::KindTable;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

pub const F_DIR: u8 = 1;
pub const F_SYMLINK: u8 = 2;
pub const F_UNREADABLE: u8 = 4;
pub const F_MOUNT: u8 = 8;
pub const F_HARDLINK_DUP: u8 = 16;
/// Deleted through InventoryX since the scan. Kept in place so ids stay valid; hidden
/// from every listing and counted as nothing.
pub const F_REMOVED: u8 = 32;

/// Marks a folder that exists on more than one source (a share spread over several disks).
pub const SOURCE_MERGED: u8 = 255;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Node {
    /// Size as `du` counts it: of the files with several hard links only one link counts
    /// (see `F_HARDLINK_DUP`), the others are 0, and folders add up what counts.
    pub logical: u64,
    pub physical: u64,
    /// Size with every hard link counted in full ("apparent" size).
    pub full_logical: u64,
    pub full_physical: u64,
    pub name_off: u32,
    pub parent: u32,
    pub first_child: u32,
    pub child_count: u32,
    /// Number of files at or below this node.
    pub files: u32,
    /// Last modification time, seconds since 1970 (0 if unknown).
    pub mtime: u32,
    pub name_len: u16,
    pub kind: u16,
    pub flags: u8,
    pub source: u8,
    /// Number of hard links of a file (saturating); 0 or 1 for everything else. Also keeps
    /// the struct free of hidden padding, so it can be written to disk as it is.
    pub nlink: u16,
}

const _: () = assert!(std::mem::size_of::<Node>() == 64);

/// One file that has several hard links, as seen in the scan. The records of one inode are
/// next to each other and in a fixed order (by path); the first one is the link that counts.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct LinkRec {
    pub dev: u64,
    pub ino: u64,
    /// Links the inode has on disk, which may be more than the scan saw.
    pub nlink: u32,
    pub node: u32,
}

const _: () = assert!(std::mem::size_of::<LinkRec>() == 24);

impl Node {
    pub fn is_dir(&self) -> bool { self.flags & F_DIR != 0 }
    pub fn is_removed(&self) -> bool { self.flags & F_REMOVED != 0 }
    /// Like `size`; with `full` every hard link counts in full.
    pub fn size_in(&self, physical: bool, full: bool) -> u64 {
        match (physical, full) {
            (true, false) => self.physical,
            (false, false) => self.logical,
            (true, true) => self.full_physical,
            (false, true) => self.full_logical,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Source {
    pub label: String,
    pub path: Vec<u8>,
}

#[derive(Clone)]
pub struct Index {
    pub nodes: Vec<Node>,
    pub names: Vec<u8>,
    /// ASCII-lower-cased copy of `names`, same offsets, for search.
    pub lower: Vec<u8>,
    pub kinds: Arc<KindTable>,
    pub label: String,
    pub display_root: Vec<u8>,
    pub sources: Vec<Source>,
    pub unreadable: u32,
    pub finished: SystemTime,
    pub duration: Duration,
    pub fs_total: u64,
    pub fs_free: u64,
    /// Files with several hard links, grouped by inode (see `LinkRec`).
    pub links: Vec<LinkRec>,
    /// Indexes into `links`, ordered by node id; not saved, see `index_links`.
    pub link_by_node: Vec<u32>,
}

pub const ROOT: u32 = 0;

impl Index {
    pub fn node(&self, id: u32) -> Option<&Node> { self.nodes.get(id as usize) }

    pub fn name(&self, id: u32) -> &[u8] {
        let n = &self.nodes[id as usize];
        &self.names[n.name_off as usize..n.name_off as usize + n.name_len as usize]
    }

    pub fn lower_name(&self, id: u32) -> &[u8] {
        let n = &self.nodes[id as usize];
        &self.lower[n.name_off as usize..n.name_off as usize + n.name_len as usize]
    }

    /// Builds `link_by_node`; call once `links` is filled.
    pub fn index_links(&mut self) {
        let mut by_node: Vec<u32> = (0..self.links.len() as u32).collect();
        by_node.sort_by_key(|&i| self.links[i as usize].node);
        self.link_by_node = by_node;
    }

    fn link_pos(&self, id: u32) -> Option<usize> {
        let at = self.link_by_node.binary_search_by_key(&id, |&i| self.links[i as usize].node).ok()?;
        Some(self.link_by_node[at] as usize)
    }

    /// All links of the inode `id` belongs to, in path order (the first one counted when
    /// the scan ended; after deletions `F_HARDLINK_DUP` says which one counts now).
    /// Empty if `id` is not a hard-linked file.
    pub fn link_group(&self, id: u32) -> &[LinkRec] {
        match self.link_range(id) {
            Some(r) => &self.links[r],
            None => &[],
        }
    }

    fn link_range(&self, id: u32) -> Option<Range<usize>> {
        let pos = self.link_pos(id)?;
        let key = (self.links[pos].dev, self.links[pos].ino);
        let start = self.links.partition_point(|l| (l.dev, l.ino) < key);
        let end = self.links.partition_point(|l| (l.dev, l.ino) <= key);
        Some(start..end)
    }

    /// Space that deleting `id` and everything below it gives back: what counts below it,
    /// minus the files that keep another hard link outside it.
    pub fn freed(&self, id: u32) -> (u64, u64) {
        let top = &self.nodes[id as usize];
        if top.is_removed() { return (0, 0); }
        let mut out = (top.logical, top.physical);
        // Per inode: links inside, and the size of the link that counts if it is inside.
        let mut seen: std::collections::HashMap<(u64, u64), (u32, u32, Option<(u64, u64)>)> = Default::default();
        let mut stack = vec![id];
        while let Some(cur) = stack.pop() {
            let n = &self.nodes[cur as usize];
            if n.is_removed() { continue; }
            if n.is_dir() { stack.extend(self.children(cur)); continue; }
            let Some(pos) = self.link_pos(cur) else { continue };
            let rec = &self.links[pos];
            let e = seen.entry((rec.dev, rec.ino)).or_insert((0, rec.nlink, None));
            e.0 += 1;
            if n.flags & F_HARDLINK_DUP == 0 { e.2 = Some((n.logical, n.physical)); }
        }
        for (inside, nlink, counted) in seen.into_values() {
            if inside < nlink {
                if let Some((l, p)) = counted {
                    out.0 = out.0.saturating_sub(l);
                    out.1 = out.1.saturating_sub(p);
                }
            }
        }
        out
    }

    /// Children, sorted by physical size, largest first.
    pub fn children(&self, id: u32) -> Range<u32> {
        let n = &self.nodes[id as usize];
        n.first_child..n.first_child + n.child_count
    }

    /// Ids from the root down to `id`, inclusive.
    pub fn ancestors(&self, id: u32) -> Vec<u32> {
        let mut chain = vec![id];
        let mut cur = id;
        while cur != ROOT {
            cur = self.nodes[cur as usize].parent;
            chain.push(cur);
        }
        chain.reverse();
        chain
    }

    fn relative(&self, id: u32, out: &mut Vec<u8>) {
        for a in self.ancestors(id).into_iter().skip(1) {
            if out.last() != Some(&b'/') { out.push(b'/'); }
            out.extend_from_slice(self.name(a));
        }
    }

    /// Path as the user knows it (the NAS path, such as `/volume1/photo/a.jpg`).
    pub fn display_path(&self, id: u32) -> Vec<u8> {
        let mut p = self.display_root.clone();
        self.relative(id, &mut p);
        p
    }

    /// Path on the disk that actually holds the item, when it lives on exactly one.
    pub fn real_path(&self, id: u32) -> Vec<u8> {
        let src = self.nodes[id as usize].source;
        match self.sources.get(src as usize) {
            Some(s) => {
                let mut p = s.path.clone();
                self.relative(id, &mut p);
                p
            }
            None => self.display_path(id),
        }
    }

    /// Children that have not been deleted since the scan.
    pub fn live_children(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        self.children(id).filter(|&c| !self.nodes[c as usize].is_removed())
    }

    /// Records that `id` (and everything below it) was deleted: it disappears from
    /// listings and its size and file count come off every folder above it. A hard-linked
    /// file that counted here but keeps another link elsewhere stays counted, by that link.
    pub fn mark_removed(&mut self, id: u32) {
        if id == ROOT || self.nodes[id as usize].is_removed() { return; }
        let (logical, physical, files, full_logical, full_physical) = {
            let n = &self.nodes[id as usize];
            (n.logical, n.physical, n.files, n.full_logical, n.full_physical)
        };
        // Space that really comes back: a file with another link outside gives nothing.
        let freed = self.freed(id).1;
        let mut up = self.nodes[id as usize].parent;
        loop {
            let n = &mut self.nodes[up as usize];
            n.logical = n.logical.saturating_sub(logical);
            n.physical = n.physical.saturating_sub(physical);
            n.full_logical = n.full_logical.saturating_sub(full_logical);
            n.full_physical = n.full_physical.saturating_sub(full_physical);
            n.files = n.files.saturating_sub(files);
            if up == ROOT { break; }
            up = n.parent;
        }
        // Linked files in the removed part, and which of them counted.
        let (mut linked, mut counted) = (Vec::new(), Vec::new());
        let mut stack = vec![id];
        while let Some(cur) = stack.pop() {
            stack.extend(self.children(cur));
            if !self.nodes[cur as usize].is_removed() && self.link_pos(cur).is_some() {
                linked.push(cur);
                if self.nodes[cur as usize].flags & F_HARDLINK_DUP == 0 { counted.push(cur); }
            }
            let n = &mut self.nodes[cur as usize];
            n.flags |= F_REMOVED;
            n.logical = 0;
            n.physical = 0;
            n.full_logical = 0;
            n.full_physical = 0;
            n.files = 0;
        }
        // Every deleted link is one link fewer on disk, for those that remain too.
        for &gone in &linked {
            let Some(range) = self.link_range(gone) else { continue };
            for i in range.clone() {
                self.links[i].nlink = self.links[i].nlink.saturating_sub(1);
                let n = &mut self.nodes[self.links[i].node as usize];
                n.nlink = n.nlink.saturating_sub(1);
            }
        }
        // The first remaining link (path order) of each inode that lost its counting link takes over.
        for &gone in &counted {
            let heir = self.link_group(gone).iter().map(|l| l.node)
                .find(|&n| !self.nodes[n as usize].is_removed());
            let Some(heir) = heir else { continue };
            let (logical, physical) = {
                let n = &mut self.nodes[heir as usize];
                n.flags &= !F_HARDLINK_DUP;
                n.logical = n.full_logical;
                n.physical = n.full_physical;
                (n.logical, n.physical)
            };
            let mut up = self.nodes[heir as usize].parent;
            loop {
                let n = &mut self.nodes[up as usize];
                n.logical = n.logical.saturating_add(logical);
                n.physical = n.physical.saturating_add(physical);
                if up == ROOT { break; }
                up = n.parent;
            }
        }
        self.fs_free = self.fs_free.saturating_add(freed).min(self.fs_total);
    }

    /// Whether every link points inside the index, so that no lookup can go out of bounds.
    /// Used on an index loaded from disk.
    pub fn is_consistent(&self, kind_count: usize) -> bool {
        let n = self.nodes.len();
        if n == 0 || self.names.len() != self.lower.len() || self.nodes[0].parent != 0 { return false; }
        if !self.links.iter().all(|l| (l.node as usize) < n) { return false; }
        self.nodes.iter().enumerate().all(|(id, node)| {
            let children_ok = (node.first_child as u64 + node.child_count as u64) <= n as u64
                // children come after their parent, which also rules out cycles
                && (node.child_count == 0 || node.first_child as usize > id);
            let parent = &self.nodes[(node.parent as usize).min(n - 1)];
            let parent_ok = id == 0 || ((node.parent as usize) < id
                && (parent.first_child as usize..parent.first_child as usize + parent.child_count as usize).contains(&id));
            children_ok && parent_ok
                && (node.name_off as u64 + node.name_len as u64) <= self.names.len() as u64
                && (node.kind as usize) < kind_count
                && (node.is_dir() || node.child_count == 0)
        })
    }

    /// Every place `id` may be on disk: one path, or for a folder that spans disks, the
    /// same relative path on each of them (not all need exist).
    pub fn paths_on_disk(&self, id: u32) -> Vec<Vec<u8>> {
        if (self.nodes[id as usize].source as usize) < self.sources.len() {
            return vec![self.real_path(id)];
        }
        self.sources.iter().map(|s| {
            let mut p = s.path.clone();
            self.relative(id, &mut p);
            p
        }).collect()
    }

    pub fn memory_bytes(&self) -> u64 {
        (self.nodes.capacity() * std::mem::size_of::<Node>() + self.names.capacity() + self.lower.capacity()) as u64
    }

    /// Space used on the scanned filesystems by things outside the scan.
    pub fn other_space(&self) -> u64 {
        let used = self.fs_total.saturating_sub(self.fs_free);
        used.saturating_sub(self.nodes[ROOT as usize].physical)
    }
}
