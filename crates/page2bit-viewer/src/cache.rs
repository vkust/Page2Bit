//! Byte-budgeted LRU cache of egui page textures.
//!
//! The cache only owns [`egui::TextureHandle`]s and accounts their byte cost;
//! texture upload happens on the UI thread before inserting.

use std::collections::HashMap;

use page2bit_core::page_set::PageId;

use crate::text_layer::TextLayer;

/// Default cache budget: 256 MiB.
pub const DEFAULT_BUDGET_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CacheKey {
    Page {
        page_id: PageId,
        rotation: i32,
        scale_q: u32,
    },
    Thumbnail {
        page_id: PageId,
        rotation: i32,
    },
}

/// Key for a cached page text layer: a page's glyph coordinates depend on the
/// effective rotation it was extracted with, so rotation is part of the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextCacheKey {
    pub page_id: PageId,
    pub rotation: i32,
}

/// Text layers extracted by the worker, keyed by page id and effective
/// rotation. Unlike the texture cache there is no byte budget: page text is
/// small and stays valid for the lifetime of the page reference.
#[derive(Default)]
pub struct TextLayerCache {
    entries: HashMap<TextCacheKey, TextLayer>,
}

impl TextLayerCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, key: &TextCacheKey) -> Option<&TextLayer> {
        self.entries.get(key)
    }

    pub fn contains(&self, key: &TextCacheKey) -> bool {
        self.entries.contains_key(key)
    }

    pub fn insert(&mut self, key: TextCacheKey, layer: TextLayer) {
        self.entries.insert(key, layer);
    }

    /// Drop every cached text layer belonging to `page_id` (all rotations).
    /// Returns the number of removed entries.
    pub fn remove_page(&mut self, page_id: PageId) -> usize {
        let before = self.entries.len();
        self.entries.retain(|key, _| key.page_id != page_id);
        before - self.entries.len()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

struct CacheEntry {
    texture: egui::TextureHandle,
    bytes: usize,
    last_used: u64,
}

/// Least-recently-used texture cache bounded by total texture bytes.
pub struct LruTextureCache {
    entries: HashMap<CacheKey, CacheEntry>,
    budget_bytes: usize,
    total_bytes: usize,
    tick: u64,
}

impl Default for LruTextureCache {
    fn default() -> Self {
        Self::new(DEFAULT_BUDGET_BYTES)
    }
}

impl LruTextureCache {
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            budget_bytes,
            total_bytes: 0,
            tick: 0,
        }
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    /// Insert or replace `key`. The new entry is never evicted by older
    /// entries; if `bytes` alone exceeds the budget the new entry is dropped
    /// instead.
    pub fn insert(&mut self, key: CacheKey, texture: egui::TextureHandle, bytes: usize) {
        if let Some(previous) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(previous.bytes);
        }
        if bytes > self.budget_bytes {
            return;
        }
        let last_used = self.next_tick();
        self.entries.insert(
            key.clone(),
            CacheEntry {
                texture,
                bytes,
                last_used,
            },
        );
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.evict_lru(Some(&key));
    }

    /// Look up a texture and mark it as most recently used.
    pub fn get(&mut self, key: &CacheKey) -> Option<&egui::TextureHandle> {
        let tick = self.next_tick();
        let entry = self.entries.get_mut(key)?;
        entry.last_used = tick;
        Some(&entry.texture)
    }

    pub fn remove(&mut self, key: &CacheKey) {
        if let Some(removed) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
        }
    }

    /// Drop every page and thumbnail texture belonging to `page_id` (all
    /// rotations and scales). Returns the number of removed entries.
    pub fn remove_page(&mut self, page_id: PageId) -> usize {
        let before = self.entries.len();
        self.entries.retain(|key, _| match key {
            CacheKey::Page { page_id: id, .. } | CacheKey::Thumbnail { page_id: id, .. } => {
                *id != page_id
            }
        });
        let removed = before - self.entries.len();
        if removed > 0 {
            self.total_bytes = self.entries.values().map(|entry| entry.bytes).sum();
        }
        removed
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    /// Change the budget and evict least-recently-used entries if needed.
    pub fn set_budget(&mut self, budget_bytes: usize) {
        self.budget_bytes = budget_bytes;
        self.evict_lru(None);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    fn evict_lru(&mut self, protected: Option<&CacheKey>) {
        while self.total_bytes > self.budget_bytes {
            let victim = self
                .entries
                .iter()
                .filter(|(candidate, _)| protected.is_none_or(|key| *candidate != key))
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(candidate, _)| candidate.clone());
            let Some(victim) = victim else {
                break;
            };
            if let Some(removed) = self.entries.remove(&victim) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            }
        }
    }
}
