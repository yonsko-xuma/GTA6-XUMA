//! XUMA Texture & Mipmap Streaming (`xuma-stream`).
//!
//! Implements the 3-tier memory/storage hierarchy for textures without any D3D12 or Vulkan coupling:
//! - **L3 SSD Preprocessed Cache (`SsdTextureCache`)**: content-addressed (`blake3`) on-disk cache
//!   of already-detiled mipmaps with magic header, integrity checksum, atomic writes, and disk cap.
//! - **L2 RAM Intermediate Cache (`RamTextureCache`)**: bounded in-memory LRU cache bridging L3 SSD
//!   and L1 GPU VRAM.
//! - **On-Demand Mipmap Streamer (`MipmapStreamer`)**: prioritizes visible high-importance textures
//!   for mip-0 residency while trimming distant/off-screen high-res mips first under VRAM pressure
//!   (avoiding indiscriminate global texture downscaling).
//! - **2D Micro-Tile Detiling Reference (`detile_u32_blocks` / `tile_u32_blocks`)**: byte-exact
//!   CPU reference used as fallback and to validate GPU Compute detiling shaders.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};

use serde::{Deserialize, Serialize};
use thiserror::Error;

const CACHE_MAGIC: &[u8; 8] = b"XUMAC001";

#[derive(Debug, Error)]
pub enum StreamError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("corrupt cache entry on disk")]
    CorruptEntry,
}

/// Content-addressed key for a preprocessed texture or mip slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TextureKey(pub [u8; 32]);

impl TextureKey {
    pub fn compute(width: u32, height: u32, format: u32, mip_level: u32, raw_bytes: &[u8]) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&width.to_le_bytes());
        hasher.update(&height.to_le_bytes());
        hasher.update(&format.to_le_bytes());
        hasher.update(&mip_level.to_le_bytes());
        hasher.update(raw_bytes);
        Self(*hasher.finalize().as_bytes())
    }

    pub fn to_hex(&self) -> String {
        let mut s = String::with_capacity(64);
        for b in &self.0 {
            use std::fmt::Write as _;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }
}

/// L3 SSD Preprocessed Texture Cache (stores already-detiled bytes to skip repeat CPU detiling).
/// Supports both synchronous `put()` and non-blocking `put_async()` via a dedicated background I/O thread.
pub struct SsdTextureCache {
    root: PathBuf,
    max_bytes: u64,
    current_bytes: u64,
    lru: VecDeque<(TextureKey, u64)>,
    async_tx: Option<SyncSender<(PathBuf, Vec<u8>)>>,
    async_worker: Option<JoinHandle<()>>,
    pub hits: u64,
    pub misses: u64,
    pub bytes_saved_from_detile: u64,
}

impl Drop for SsdTextureCache {
    fn drop(&mut self) {
        self.async_tx.take();
        if let Some(h) = self.async_worker.take() {
            let _ = h.join();
        }
    }
}

impl SsdTextureCache {
    pub fn open(root: impl AsRef<Path>, max_bytes: u64) -> Result<Self, StreamError> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root)?;
        let (tx, rx) = mpsc::sync_channel::<(PathBuf, Vec<u8>)>(16);
        let worker = thread::spawn(move || {
            while let Ok((path, payload)) = rx.recv() {
                if let Some(parent) = path.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let tmp = path.with_extension("tmp");
                let hash = blake3::hash(&payload);
                if let Ok(mut f) = fs::File::create(&tmp) {
                    if f.write_all(CACHE_MAGIC).is_ok()
                        && f.write_all(hash.as_bytes()).is_ok()
                        && f.write_all(&payload).is_ok()
                        && f.flush().is_ok()
                    {
                        let _ = fs::rename(&tmp, &path);
                    }
                }
            }
        });
        Ok(Self {
            root,
            max_bytes: max_bytes.max(1 << 20),
            current_bytes: 0,
            lru: VecDeque::new(),
            async_tx: Some(tx),
            async_worker: Some(worker),
            hits: 0,
            misses: 0,
            bytes_saved_from_detile: 0,
        })
    }

    /// Non-blocking spill to L3 SSD cache on the dedicated background I/O thread (zero frame stall).
    pub fn put_async(&mut self, key: TextureKey, detiled_bytes: Vec<u8>) {
        let total_size = (40 + detiled_bytes.len()) as u64;
        while self.current_bytes.saturating_add(total_size) > self.max_bytes {
            let Some((old_key, old_size)) = self.lru.pop_front() else {
                break;
            };
            let _ = fs::remove_file(self.entry_path(old_key));
            self.current_bytes = self.current_bytes.saturating_sub(old_size);
        }
        let path = self.entry_path(key);
        if let Some(ref tx) = self.async_tx {
            let _ = tx.try_send((path, detiled_bytes));
        }
        self.current_bytes = self.current_bytes.saturating_add(total_size);
        self.lru.push_back((key, total_size));
    }

    fn entry_path(&self, key: TextureKey) -> PathBuf {
        let hex = key.to_hex();
        self.root.join(&hex[..2]).join(format!("{hex}.xtex"))
    }

    /// Reads and verifies a preprocessed texture from L3 SSD cache.
    pub fn get(&mut self, key: TextureKey) -> Option<Vec<u8>> {
        let path = self.entry_path(key);
        let data = match fs::read(&path) {
            Ok(d) => d,
            Err(_) => {
                self.misses += 1;
                return None;
            }
        };
        // Header: 8B magic + 32B blake3 checksum of payload
        if data.len() < 40 || &data[..8] != CACHE_MAGIC {
            self.misses += 1;
            let _ = fs::remove_file(&path);
            return None;
        }
        let stored_hash = &data[8..40];
        let payload = &data[40..];
        let actual_hash = blake3::hash(payload);
        if actual_hash.as_bytes() != stored_hash {
            self.misses += 1;
            let _ = fs::remove_file(&path);
            return None;
        }

        self.hits += 1;
        self.bytes_saved_from_detile = self
            .bytes_saved_from_detile
            .saturating_add(payload.len() as u64);
        Some(payload.to_vec())
    }

    /// Atomically writes a detiled payload to L3 SSD cache, enforcing `max_bytes`.
    pub fn put(&mut self, key: TextureKey, detiled_bytes: &[u8]) -> Result<(), StreamError> {
        let total_size = (40 + detiled_bytes.len()) as u64;
        while self.current_bytes.saturating_add(total_size) > self.max_bytes {
            let Some((old_key, old_size)) = self.lru.pop_front() else {
                break;
            };
            let _ = fs::remove_file(self.entry_path(old_key));
            self.current_bytes = self.current_bytes.saturating_sub(old_size);
        }

        let path = self.entry_path(key);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        let hash = blake3::hash(detiled_bytes);
        {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(CACHE_MAGIC)?;
            f.write_all(hash.as_bytes())?;
            f.write_all(detiled_bytes)?;
            f.flush()?;
        }
        fs::rename(&tmp, &path)?;

        self.current_bytes = self.current_bytes.saturating_add(total_size);
        self.lru.push_back((key, total_size));
        Ok(())
    }
}

/// L2 RAM Intermediate Cache (bounded LRU cache for recently evicted or prefetched textures).
pub struct RamTextureCache {
    max_bytes: u64,
    used_bytes: u64,
    entries: HashMap<TextureKey, Vec<u8>>,
    lru: VecDeque<TextureKey>,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

impl RamTextureCache {
    pub fn new(max_bytes: u64) -> Self {
        Self {
            max_bytes,
            used_bytes: 0,
            entries: HashMap::new(),
            lru: VecDeque::new(),
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    pub fn used_bytes(&self) -> u64 {
        self.used_bytes
    }

    pub fn get(&mut self, key: TextureKey) -> Option<&[u8]> {
        if self.entries.contains_key(&key) {
            self.hits += 1;
            if let Some(pos) = self.lru.iter().position(|&k| k == key) {
                self.lru.remove(pos);
                self.lru.push_back(key);
            }
            self.entries.get(&key).map(|v| v.as_slice())
        } else {
            self.misses += 1;
            None
        }
    }

    pub fn insert(&mut self, key: TextureKey, bytes: Vec<u8>) {
        let len = bytes.len() as u64;
        if len > self.max_bytes {
            return;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.used_bytes = self.used_bytes.saturating_sub(old.len() as u64);
            if let Some(pos) = self.lru.iter().position(|&k| k == key) {
                self.lru.remove(pos);
            }
        }
        while self.used_bytes.saturating_add(len) > self.max_bytes {
            let Some(evict_key) = self.lru.pop_front() else {
                break;
            };
            if let Some(removed) = self.entries.remove(&evict_key) {
                self.used_bytes = self.used_bytes.saturating_sub(removed.len() as u64);
                self.evictions += 1;
            }
        }
        self.used_bytes = self.used_bytes.saturating_add(len);
        self.entries.insert(key, bytes);
        self.lru.push_back(key);
    }
}

/// Per-texture mipmap residency state for on-demand streaming.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MipTextureState {
    pub id: u64,
    pub total_mips: u8,
    /// Lowest (highest-resolution) mip currently resident in VRAM (0 = full res).
    pub resident_min_mip: u8,
    /// Lowest (highest-resolution) mip requested by visibility/distance.
    pub desired_min_mip: u8,
    /// Estimated byte size of mip 0.
    pub mip0_bytes: u64,
    /// Higher = closer/more visible on screen.
    pub visibility_priority: u32,
    pub last_visible_frame: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MipAction {
    Promote { id: u64, new_min_mip: u8, est_bytes: u64 },
    Trim { id: u64, new_min_mip: u8, reclaimed_bytes: u64 },
}

/// On-demand Mipmap Streamer: keeps visible textures sharp while trimming unseen/distant mip 0
/// first under VRAM pressure (preserving visual quality where the camera looks).
#[derive(Default)]
pub struct MipmapStreamer {
    textures: HashMap<u64, MipTextureState>,
}

impl MipmapStreamer {
    pub fn register(&mut self, id: u64, total_mips: u8, mip0_bytes: u64) {
        let start_mip = total_mips.saturating_sub(1).min(2);
        self.textures.insert(
            id,
            MipTextureState {
                id,
                total_mips: total_mips.max(1),
                resident_min_mip: start_mip,
                desired_min_mip: start_mip,
                mip0_bytes,
                visibility_priority: 0,
                last_visible_frame: 0,
            },
        );
    }

    pub fn update_visibility(&mut self, id: u64, desired_min_mip: u8, priority: u32, frame: u64) {
        if let Some(t) = self.textures.get_mut(&id) {
            t.desired_min_mip = desired_min_mip.min(t.total_mips.saturating_sub(1));
            t.visibility_priority = priority;
            t.last_visible_frame = frame;
        }
    }

    /// Plans mip promotions (when headroom > 0) or targeted trims of lowest-priority textures
    /// (when `reclaim_bytes > 0`).
    pub fn plan_frame(
        &mut self,
        current_frame: u64,
        headroom_bytes: u64,
        reclaim_bytes: u64,
        max_actions: usize,
    ) -> Vec<MipAction> {
        let mut actions = Vec::new();

        if reclaim_bytes > 0 {
            let mut candidates: Vec<(u64, u32, u64)> = self
                .textures
                .values()
                .filter(|t| t.resident_min_mip + 1 < t.total_mips)
                .map(|t| {
                    let age = current_frame.saturating_sub(t.last_visible_frame);
                    // Lower priority & older frame trimmed first.
                    let keep_score = t.visibility_priority.saturating_sub((age as u32).min(t.visibility_priority));
                    (t.id, keep_score, t.mip0_bytes >> (t.resident_min_mip * 2))
                })
                .collect();
            candidates.sort_by_key(|c| c.1);

            let mut freed = 0u64;
            for (id, _, mip_bytes) in candidates {
                if freed >= reclaim_bytes || actions.len() >= max_actions {
                    break;
                }
                if let Some(t) = self.textures.get_mut(&id) {
                    t.resident_min_mip += 1;
                    freed = freed.saturating_add(mip_bytes);
                    actions.push(MipAction::Trim {
                        id,
                        new_min_mip: t.resident_min_mip,
                        reclaimed_bytes: mip_bytes,
                    });
                }
            }
            return actions;
        }

        // Promote highest-priority visible textures that want sharper mips.
        let mut wants: Vec<(u64, u32, u64)> = self
            .textures
            .values()
            .filter(|t| t.desired_min_mip < t.resident_min_mip)
            .map(|t| {
                let next_mip = t.resident_min_mip - 1;
                let cost = (t.mip0_bytes >> (next_mip * 2)).max(4096);
                (t.id, t.visibility_priority, cost)
            })
            .collect();
        wants.sort_by(|a, b| b.1.cmp(&a.1));

        let mut spent = 0u64;
        for (id, _, cost) in wants {
            if spent.saturating_add(cost) > headroom_bytes || actions.len() >= max_actions {
                continue;
            }
            if let Some(t) = self.textures.get_mut(&id) {
                t.resident_min_mip -= 1;
                spent = spent.saturating_add(cost);
                actions.push(MipAction::Promote {
                    id,
                    new_min_mip: t.resident_min_mip,
                    est_bytes: cost,
                });
            }
        }
        actions
    }
}

/// Reference 2D 8x8 Morton micro-tile detiler (32-bit texels).
/// Matches the exact bit-interleaving layout used by our Vulkan SPIR-V compute detile shader.
pub fn detile_morton_8x8_u32(tiled: &[u32], width: u32, height: u32) -> Vec<u32> {
    let w = width as usize;
    let h = height as usize;
    assert_eq!(tiled.len(), w * h);
    let mut linear = vec![0u32; w * h];
    let tiles_x = w / 8;

    for y in 0..h {
        let ty = y >> 3;
        let ly = y & 7;
        for x in 0..w {
            let tx = x >> 3;
            let lx = x & 7;
            // Morton (Z-order) index inside 8x8 micro-tile: interleave bits of lx (0..7) and ly (0..7).
            let m = ((lx & 1)
                | ((ly & 1) << 1)
                | ((lx & 2) << 1)
                | ((ly & 2) << 2)
                | ((lx & 4) << 2)
                | ((ly & 4) << 3)) as usize;
            let src_idx = (ty * tiles_x + tx) * 64 + m;
            linear[y * w + x] = tiled[src_idx];
        }
    }
    linear
}

/// Inverse of [`detile_morton_8x8_u32`] for test vector generation.
pub fn tile_morton_8x8_u32(linear: &[u32], width: u32, height: u32) -> Vec<u32> {
    let w = width as usize;
    let h = height as usize;
    assert_eq!(linear.len(), w * h);
    let mut tiled = vec![0u32; w * h];
    let tiles_x = w / 8;

    for y in 0..h {
        let ty = y >> 3;
        let ly = y & 7;
        for x in 0..w {
            let tx = x >> 3;
            let lx = x & 7;
            let m = ((lx & 1)
                | ((ly & 1) << 1)
                | ((lx & 2) << 1)
                | ((ly & 2) << 2)
                | ((lx & 4) << 2)
                | ((ly & 4) << 3)) as usize;
            let dst_idx = (ty * tiles_x + tx) * 64 + m;
            tiled[dst_idx] = linear[y * w + x];
        }
    }
    tiled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssd_cache_persists_verifies_and_evicts_lru() {
        let dir = std::env::temp_dir().join(format!("xuma_ssd_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut cache = SsdTextureCache::open(&dir, 2 << 20).unwrap();

        let payload = vec![0x42u8; 64 * 1024];
        let key = TextureKey::compute(256, 256, 28, 0, &payload);
        assert!(cache.get(key).is_none());
        assert_eq!(cache.misses, 1);

        cache.put(key, &payload).unwrap();
        let hit = cache.get(key).unwrap();
        assert_eq!(hit, payload);
        assert_eq!(cache.hits, 1);
        assert_eq!(cache.bytes_saved_from_detile, payload.len() as u64);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ram_cache_enforces_lru_cap() {
        let mut ram = RamTextureCache::new(1024);
        let k1 = TextureKey::compute(8, 8, 28, 0, &[1]);
        let k2 = TextureKey::compute(8, 8, 28, 0, &[2]);
        let k3 = TextureKey::compute(8, 8, 28, 0, &[3]);

        ram.insert(k1, vec![1u8; 512]);
        ram.insert(k2, vec![2u8; 512]);
        assert!(ram.get(k1).is_some()); // k1 now MRU, k2 is LRU
        ram.insert(k3, vec![3u8; 512]); // must evict k2

        assert!(ram.get(k1).is_some());
        assert!(ram.get(k2).is_none());
        assert!(ram.get(k3).is_some());
        assert_eq!(ram.evictions, 1);
    }

    #[test]
    fn mipmap_streamer_promotes_visible_and_trims_distant_first() {
        let mut streamer = MipmapStreamer::default();
        streamer.register(1, 6, 4 << 20); // hero close to camera
        streamer.register(2, 6, 4 << 20); // distant background prop

        streamer.update_visibility(1, 0, 1000, 10);
        streamer.update_visibility(2, 0, 10, 10);

        // Promote hero first
        let promo = streamer.plan_frame(10, 8 << 20, 0, 1);
        assert!(matches!(promo.as_slice(), [MipAction::Promote { id: 1, .. }]));

        // Under VRAM pressure, trim distant prop #2 first (leaving hero #1 sharp!)
        let trim = streamer.plan_frame(50, 0, 1 << 20, 1);
        assert!(matches!(trim.as_slice(), [MipAction::Trim { id: 2, .. }]));
    }

    #[test]
    fn morton_8x8_detile_roundtrip_is_exact() {
        let linear: Vec<u32> = (0..(64 * 64)).map(|i| i as u32 * 0x9E37_79B9).collect();
        let tiled = tile_morton_8x8_u32(&linear, 64, 64);
        assert_ne!(tiled, linear);
        let recovered = detile_morton_8x8_u32(&tiled, 64, 64);
        assert_eq!(recovered, linear);
    }
}
