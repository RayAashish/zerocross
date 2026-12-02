use crate::cache::MmapSource;
use crate::edl::EdlState;
use crate::EngineError;
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::sync::Arc;

pub const MIPMAP_BLOCK_SIZES: [usize; 5] = [64, 256, 1024, 4096, 16384];
const MAGIC: &[u8; 8] = b"SNMP0001";

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct PeakBucket {
    pub min: f32,
    pub max: f32,
    pub rms: f32,
}

#[derive(Debug, Clone)]
pub struct MipmapLevel {
    pub block_size: usize,
    pub buckets: Vec<PeakBucket>,
}

#[derive(Debug, Clone)]
pub struct MipmapPyramid {
    pub source_id: u64,
    pub sample_rate: u32,
    pub total_frames: u64,
    pub levels: [MipmapLevel; 5],
}

impl MipmapPyramid {
    /// Builds all 5 mipmap levels in parallel using Rayon and persists to `<cache_dir>/source_<id>.mipmap.bin`.
    pub fn build_or_load(source: &MmapSource, cache_dir: &Path) -> Result<Arc<Self>, EngineError> {
        let cache_file = cache_dir.join(format!("source_{}.mipmap.bin", source.id));
        if cache_file.exists() {
            if let Ok(loaded) = Self::load_from_file(&cache_file, source.id, source.sample_rate, source.total_frames) {
                return Ok(Arc::new(loaded));
            }
        }
        let built = Self::build_from_source(source);
        if let Err(e) = built.save_to_file(&cache_file) {
            log::warn!("Failed persisting mipmap cache {}: {}", cache_file.display(), e);
        }
        Ok(Arc::new(built))
    }

    pub fn build_from_source(source: &MmapSource) -> Self {
        let samples = source.samples_f32();
        let total_frames = source.total_frames as usize;
        let base_block = MIPMAP_BLOCK_SIZES[0]; // 64
        let frame_slice_len = (total_frames * 2).min(samples.len());
        let interleaved = &samples[..frame_slice_len];

        // Level 0: 64 stereo frames = 128 f32 values per chunk
        let l0_buckets: Vec<PeakBucket> = interleaved
            .par_chunks(base_block * 2)
            .map(|chunk| {
                let mut min_v = f32::INFINITY;
                let mut max_v = f32::NEG_INFINITY;
                let mut sum_sq = 0.0_f64;
                let frames = chunk.len() / 2;
                for f in 0..frames {
                    let mono = 0.5 * (chunk[f * 2] + chunk[f * 2 + 1]);
                    if mono < min_v {
                        min_v = mono;
                    }
                    if mono > max_v {
                        max_v = mono;
                    }
                    sum_sq += (mono as f64) * (mono as f64);
                }
                if frames == 0 {
                    PeakBucket::default()
                } else {
                    PeakBucket {
                        min: min_v,
                        max: max_v,
                        rms: (sum_sq / frames as f64).sqrt() as f32,
                    }
                }
            })
            .collect();

        let l1_buckets = reduce_level_x4(&l0_buckets);
        let l2_buckets = reduce_level_x4(&l1_buckets);
        let l3_buckets = reduce_level_x4(&l2_buckets);
        let l4_buckets = reduce_level_x4(&l3_buckets);

        Self {
            source_id: source.id,
            sample_rate: source.sample_rate,
            total_frames: source.total_frames,
            levels: [
                MipmapLevel { block_size: 64, buckets: l0_buckets },
                MipmapLevel { block_size: 256, buckets: l1_buckets },
                MipmapLevel { block_size: 1024, buckets: l2_buckets },
                MipmapLevel { block_size: 4096, buckets: l3_buckets },
                MipmapLevel { block_size: 16384, buckets: l4_buckets },
            ],
        }
    }

    pub fn save_to_file(&self, path: &Path) -> Result<(), EngineError> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(path)
            .map_err(|e| EngineError::Io {
                msg: format!("Failed writing mipmap {}: {}", path.display(), e),
            })?;
        let mut w = BufWriter::with_capacity(128 * 1024, file);
        w.write_all(MAGIC).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        w.write_all(&self.sample_rate.to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        w.write_all(&self.total_frames.to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        for lvl in &self.levels {
            let count = lvl.buckets.len() as u64;
            w.write_all(&(lvl.block_size as u32).to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
            w.write_all(&count.to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
            for b in &lvl.buckets {
                w.write_all(&b.min.to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
                w.write_all(&b.max.to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
                w.write_all(&b.rms.to_le_bytes()).map_err(|e| EngineError::Io { msg: e.to_string() })?;
            }
        }
        w.flush().map_err(|e| EngineError::Io { msg: e.to_string() })?;
        Ok(())
    }

    pub fn load_from_file(
        path: &Path,
        source_id: u64,
        expected_sr: u32,
        expected_frames: u64,
    ) -> Result<Self, EngineError> {
        let file = File::open(path).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        let mut r = BufReader::with_capacity(128 * 1024, file);
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic).map_err(|e| EngineError::Io { msg: e.to_string() })?;
        if &magic != MAGIC {
            return Err(EngineError::Decode { msg: "Invalid mipmap magic".into() });
        }
        let sr = read_u32(&mut r)?;
        let frames = read_u64(&mut r)?;
        if sr != expected_sr || frames != expected_frames {
            return Err(EngineError::Decode { msg: "Mipmap cache mismatch".into() });
        }

        let mut levels_vec = Vec::with_capacity(5);
        for expected_block in MIPMAP_BLOCK_SIZES {
            let block_size = read_u32(&mut r)? as usize;
            if block_size != expected_block {
                return Err(EngineError::Decode { msg: "Unexpected mipmap block size".into() });
            }
            let count = read_u64(&mut r)? as usize;
            let mut buckets = Vec::with_capacity(count);
            let mut raw = [0u8; 12];
            for _ in 0..count {
                r.read_exact(&mut raw).map_err(|e| EngineError::Io { msg: e.to_string() })?;
                let min = f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
                let max = f32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
                let rms = f32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
                buckets.push(PeakBucket { min, max, rms });
            }
            levels_vec.push(MipmapLevel { block_size, buckets });
        }
        let levels: [MipmapLevel; 5] = levels_vec.try_into().map_err(|_| EngineError::Decode {
            msg: "Invalid level count".into(),
        })?;
        Ok(Self {
            source_id,
            sample_rate: sr,
            total_frames: frames,
            levels,
        })
    }

    /// Queries `[src_start, src_end)` into a single `(min, max, rms)` summary using the best mipmap level
    /// or direct raw mmap samples when zoomed in below 64 samples. Zero heap allocations.
    #[inline]
    pub fn query_source_range(
        &self,
        source: Option<&MmapSource>,
        src_start: u64,
        src_end: u64,
    ) -> PeakBucket {
        if src_end <= src_start {
            return PeakBucket::default();
        }
        let span = src_end - src_start;
        if span < 64 {
            if let Some(src) = source {
                let mut min_v = f32::INFINITY;
                let mut max_v = f32::NEG_INFINITY;
                let mut sum_sq = 0.0_f64;
                let end = src_end.min(src.total_frames);
                let start = src_start.min(end);
                let count = end - start;
                if count == 0 {
                    return PeakBucket::default();
                }
                for f in start..end {
                    let m = src.read_mono(f);
                    if m < min_v { min_v = m; }
                    if m > max_v { max_v = m; }
                    sum_sq += (m as f64) * (m as f64);
                }
                return PeakBucket {
                    min: min_v,
                    max: max_v,
                    rms: (sum_sq / count as f64).sqrt() as f32,
                };
            }
        }

        // Pick coarsest mipmap level whose block_size <= span (or at most <= span/2 so we don't over-blur)
        let lvl = if span >= 32768 {
            &self.levels[4]
        } else if span >= 8192 {
            &self.levels[3]
        } else if span >= 2048 {
            &self.levels[2]
        } else if span >= 512 {
            &self.levels[1]
        } else {
            &self.levels[0]
        };

        let b_start = (src_start as usize) / lvl.block_size;
        let b_end = ((src_end as usize) + lvl.block_size - 1) / lvl.block_size;
        let b_end = b_end.min(lvl.buckets.len());
        if b_start >= b_end {
            return PeakBucket::default();
        }

        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        let mut sum_sq = 0.0_f64;
        let count = (b_end - b_start) as f64;
        for b in &lvl.buckets[b_start..b_end] {
            if b.min < min_v { min_v = b.min; }
            if b.max > max_v { max_v = b.max; }
            sum_sq += (b.rms as f64) * (b.rms as f64);
        }
        PeakBucket {
            min: min_v,
            max: max_v,
            rms: (sum_sq / count).sqrt() as f32,
        }
    }
}

/// Fills `out_triples` (`[min0, max0, rms0, min1, ...]`) for the visible EDL viewport
/// `[start_sample, end_sample)` across `pixel_width` columns. Zero heap allocations.
pub fn query_edl_viewport(
    edl: &EdlState,
    sources: &HashMap<u64, Arc<MmapSource>>,
    mipmaps: &HashMap<u64, Arc<MipmapPyramid>>,
    start_sample: u64,
    end_sample: u64,
    pixel_width: usize,
    out_triples: &mut [f32],
) -> usize {
    let cols = pixel_width.min(out_triples.len() / 3);
    if cols == 0 || end_sample <= start_sample || edl.clips.is_empty() {
        for v in out_triples.iter_mut().take(cols * 3) {
            *v = 0.0;
        }
        return cols;
    }

    let span = (end_sample - start_sample) as f64;
    let spp = span / cols as f64;

    for col in 0..cols {
        let t_s = start_sample + ((col as f64) * spp).floor() as u64;
        let mut t_e = start_sample + (((col + 1) as f64) * spp).ceil() as u64;
        if t_e <= t_s {
            t_e = t_s + 1;
        }

        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        let mut max_rms = 0.0_f32;
        let mut hit = false;

        // Binary search to first clip whose end might exceed t_s
        let mut idx = edl
            .clips
            .partition_point(|c| c.timeline_end_sample() <= t_s);

        while idx < edl.clips.len() {
            let clip = &edl.clips[idx];
            if clip.timeline_pos_sample >= t_e {
                break;
            }
            let overlap_start = t_s.max(clip.timeline_pos_sample);
            let overlap_end = t_e.min(clip.timeline_end_sample());
            if overlap_end > overlap_start {
                if let Some(pyramid) = mipmaps.get(&clip.source_id) {
                    let src_start = clip.source_start_sample + (overlap_start - clip.timeline_pos_sample);
                    let src_end = clip.source_start_sample + (overlap_end - clip.timeline_pos_sample);
                    let bucket = pyramid.query_source_range(
                        sources.get(&clip.source_id).map(|s| s.as_ref()),
                        src_start,
                        src_end,
                    );
                    let mid_local = ((overlap_start + overlap_end) / 2) - clip.timeline_pos_sample;
                    let gain = if clip.muted {
                        0.12
                    } else {
                        clip.envelope_at(mid_local)
                    };
                    let s_min = (bucket.min * gain).clamp(-1.0, 1.0);
                    let s_max = (bucket.max * gain).clamp(-1.0, 1.0);
                    let s_rms = (bucket.rms * gain).clamp(0.0, 1.0);
                    if s_min < min_v { min_v = s_min; }
                    if s_max > max_v { max_v = s_max; }
                    if s_rms > max_rms { max_rms = s_rms; }
                    hit = true;
                }
            }
            idx += 1;
        }

        let base = col * 3;
        if hit {
            out_triples[base] = min_v;
            out_triples[base + 1] = max_v;
            out_triples[base + 2] = max_rms;
        } else {
            out_triples[base] = 0.0;
            out_triples[base + 1] = 0.0;
            out_triples[base + 2] = 0.0;
        }
    }

    cols
}

fn reduce_level_x4(prev: &[PeakBucket]) -> Vec<PeakBucket> {
    prev.par_chunks(4)
        .map(|chunk| {
            let mut min_v = f32::INFINITY;
            let mut max_v = f32::NEG_INFINITY;
            let mut sum_sq = 0.0_f64;
            for b in chunk {
                if b.min < min_v { min_v = b.min; }
                if b.max > max_v { max_v = b.max; }
                sum_sq += (b.rms as f64) * (b.rms as f64);
            }
            PeakBucket {
                min: min_v,
                max: max_v,
                rms: (sum_sq / chunk.len().max(1) as f64).sqrt() as f32,
            }
        })
        .collect()
}

fn read_u32(r: &mut impl Read) -> Result<u32, EngineError> {
    let mut buf = [0u8; 4];
    r.read_exact(&mut buf).map_err(|e| EngineError::Io { msg: e.to_string() })?;
    Ok(u32::from_le_bytes(buf))
}

fn read_u64(r: &mut impl Read) -> Result<u64, EngineError> {
    let mut buf = [0u8; 8];
    r.read_exact(&mut buf).map_err(|e| EngineError::Io { msg: e.to_string() })?;
    Ok(u64::from_le_bytes(buf))
}
