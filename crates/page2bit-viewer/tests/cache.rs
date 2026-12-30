use egui::{Color32, ColorImage, Context, TextureOptions};
use page2bit_core::page_set::PageId;
use page2bit_viewer::cache::{CacheKey, LruTextureCache, DEFAULT_BUDGET_BYTES};

fn page_key(page: u64, rotation: i32, scale_q: u32) -> CacheKey {
    CacheKey::Page {
        page_id: PageId(page),
        rotation,
        scale_q,
    }
}

fn texture(ctx: &Context, name: &str) -> egui::TextureHandle {
    ctx.load_texture(
        name,
        ColorImage::new([1, 1], vec![Color32::WHITE]),
        TextureOptions::LINEAR,
    )
}

#[test]
fn inserts_evict_least_recently_used_within_budget() {
    let ctx = Context::default();
    let mut cache = LruTextureCache::new(250);
    cache.insert(page_key(1, 0, 1), texture(&ctx, "k1"), 100);
    cache.insert(page_key(2, 0, 1), texture(&ctx, "k2"), 100);
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.total_bytes(), 200);

    cache.insert(page_key(3, 0, 1), texture(&ctx, "k3"), 100);
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.total_bytes(), 200);
    assert!(cache.get(&page_key(1, 0, 1)).is_none());
    assert!(cache.get(&page_key(2, 0, 1)).is_some());
    assert!(cache.get(&page_key(3, 0, 1)).is_some());
}

#[test]
fn get_refreshes_recency_for_next_eviction() {
    let ctx = Context::default();
    let mut cache = LruTextureCache::new(250);
    let k1 = page_key(1, 0, 1);
    let k2 = page_key(2, 0, 1);
    let k3 = page_key(3, 0, 1);
    cache.insert(k1.clone(), texture(&ctx, "k1"), 100);
    cache.insert(k2.clone(), texture(&ctx, "k2"), 100);
    // Touch k1 so k2 becomes the least-recently-used entry.
    assert!(cache.get(&k1).is_some());
    cache.insert(k3.clone(), texture(&ctx, "k3"), 100);
    assert!(cache.get(&k2).is_none(), "k2 should have been evicted");
    assert!(cache.get(&k1).is_some(), "k1 was refreshed");
    assert!(cache.get(&k3).is_some());
    assert_eq!(cache.len(), 2);

    // Recency after k1 was fetched above: k3 is now older than k1.
    let k4 = page_key(4, 0, 1);
    cache.insert(k4.clone(), texture(&ctx, "k4"), 100);
    assert!(cache.get(&k1).is_none(), "k1 should now be evicted");
    assert!(cache.get(&k3).is_some());
    assert!(cache.get(&k4).is_some());
}

#[test]
fn updating_existing_key_replaces_bytes() {
    let ctx = Context::default();
    let mut cache = LruTextureCache::new(300);
    let k1 = page_key(1, 0, 1);
    let k2 = page_key(2, 0, 1);
    let k3 = page_key(3, 0, 1);
    cache.insert(k1.clone(), texture(&ctx, "k1"), 100);
    cache.insert(k2.clone(), texture(&ctx, "k2"), 100);
    cache.insert(k1.clone(), texture(&ctx, "k1b"), 150);
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.total_bytes(), 250);
    assert!(cache.get(&k1).is_some());
    let id = cache.get(&k1).unwrap().id();
    assert_eq!(cache.get(&k1).unwrap().id(), id);

    cache.insert(k3.clone(), texture(&ctx, "k3"), 50);
    assert_eq!(cache.len(), 3);
    assert_eq!(cache.total_bytes(), 300);
    assert!(cache.get(&k1).is_some());
    assert!(cache.get(&k2).is_some());
    assert!(cache.get(&k3).is_some());
}

#[test]
fn set_budget_shrinks_and_evicts_lru_entries() {
    let ctx = Context::default();
    let mut cache = LruTextureCache::new(300);
    let k1 = page_key(1, 0, 1);
    let k2 = page_key(2, 0, 1);
    let k3 = page_key(3, 0, 1);
    cache.insert(k1.clone(), texture(&ctx, "k1"), 100);
    cache.insert(k2.clone(), texture(&ctx, "k2"), 100);
    cache.insert(k3.clone(), texture(&ctx, "k3"), 100);

    cache.set_budget(150);
    assert!(cache.total_bytes() <= 150);
    assert_eq!(cache.len(), 1);
    assert!(cache.get(&k1).is_none());
    assert!(cache.get(&k2).is_none());
    assert!(cache.get(&k3).is_some());

    cache.set_budget(1000);
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.total_bytes(), 100);
}

#[test]
fn item_larger_than_budget_is_dropped() {
    let ctx = Context::default();
    let mut cache = LruTextureCache::new(50);
    let big = page_key(1, 0, 1);
    cache.insert(big.clone(), texture(&ctx, "big"), 100);
    assert_eq!(cache.len(), 0);
    assert_eq!(cache.total_bytes(), 0);
    assert!(cache.get(&big).is_none());

    let fits = page_key(2, 0, 1);
    cache.insert(fits.clone(), texture(&ctx, "fits"), 50);
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.total_bytes(), 50);

    let too_big = page_key(3, 0, 1);
    cache.insert(too_big.clone(), texture(&ctx, "too_big"), 51);
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.total_bytes(), 50);
    assert!(cache.get(&too_big).is_none());
    assert!(cache.get(&fits).is_some());
}

#[test]
fn default_budget_is_256_mib() {
    assert_eq!(DEFAULT_BUDGET_BYTES, 256 * 1024 * 1024);
    let ctx = Context::default();
    let mut cache = LruTextureCache::default();
    assert_eq!(cache.len(), 0);
    assert_eq!(cache.total_bytes(), 0);
    let big = page_key(1, 0, 1);
    cache.insert(big.clone(), texture(&ctx, "big"), 256 * 1024 * 1024);
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.total_bytes(), 256 * 1024 * 1024);
    let tiny = page_key(2, 0, 1);
    cache.insert(tiny.clone(), texture(&ctx, "tiny"), 1);
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.total_bytes(), 1);
    assert!(cache.get(&big).is_none());
    assert!(cache.get(&tiny).is_some());
}

#[test]
fn remove_clear_and_thumbnail_keys() {
    let ctx = Context::default();
    let mut cache = LruTextureCache::new(1000);
    let page = page_key(1, 90, 1333);
    let thumb = CacheKey::Thumbnail {
        page_id: PageId(1),
        rotation: 90,
    };
    cache.insert(page.clone(), texture(&ctx, "page"), 100);
    cache.insert(thumb.clone(), texture(&ctx, "thumb"), 20);
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.total_bytes(), 120);
    assert!(cache.get(&page).is_some());
    assert!(cache.get(&thumb).is_some());

    cache.remove(&page);
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.total_bytes(), 20);
    assert!(cache.get(&page).is_none());
    cache.remove(&page);
    assert_eq!(cache.len(), 1);

    cache.clear();
    assert_eq!(cache.len(), 0);
    assert_eq!(cache.total_bytes(), 0);
    assert!(cache.get(&thumb).is_none());
}

#[test]
fn remove_page_drops_every_rotation_and_thumbnail_for_that_page() {
    let ctx = Context::default();
    let mut cache = LruTextureCache::new(1000);
    let page_a_0 = page_key(1, 0, 1333);
    let page_a_90 = page_key(1, 90, 1333);
    let thumb_a = CacheKey::Thumbnail {
        page_id: PageId(1),
        rotation: 0,
    };
    let page_b = page_key(2, 0, 1333);
    let thumb_b = CacheKey::Thumbnail {
        page_id: PageId(2),
        rotation: 0,
    };
    cache.insert(page_a_0.clone(), texture(&ctx, "a0"), 100);
    cache.insert(page_a_90.clone(), texture(&ctx, "a90"), 40);
    cache.insert(thumb_a.clone(), texture(&ctx, "ta"), 10);
    cache.insert(page_b.clone(), texture(&ctx, "b0"), 70);
    cache.insert(thumb_b.clone(), texture(&ctx, "tb"), 5);
    assert_eq!(cache.len(), 5);
    assert_eq!(cache.total_bytes(), 225);

    assert_eq!(cache.remove_page(PageId(1)), 3);
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.total_bytes(), 75);
    assert!(cache.get(&page_a_0).is_none());
    assert!(cache.get(&page_a_90).is_none());
    assert!(cache.get(&thumb_a).is_none());
    assert!(cache.get(&page_b).is_some());
    assert!(cache.get(&thumb_b).is_some());

    // Removing an unknown page leaves everything intact.
    assert_eq!(cache.remove_page(PageId(99)), 0);
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.total_bytes(), 75);
}
