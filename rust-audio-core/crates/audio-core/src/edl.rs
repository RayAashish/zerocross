use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FadeCurve {
    Linear,
    Logarithmic,
    SCurve,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ClipSegment {
    pub id: u64,
    pub source_id: u64,
    pub source_start_sample: u64,
    pub source_end_sample: u64,
    pub timeline_pos_sample: u64,
    pub gain_db: f32,
    pub fade_in_samples: u64,
    pub fade_out_samples: u64,
    pub fade_curve: FadeCurve,
    pub muted: bool,
    pub crossfade_in_samples: u64,
}

impl ClipSegment {
    #[inline]
    pub fn duration_samples(&self) -> u64 {
        self.source_end_sample.saturating_sub(self.source_start_sample)
    }

    #[inline]
    pub fn timeline_end_sample(&self) -> u64 {
        self.timeline_pos_sample.saturating_add(self.duration_samples())
    }

    #[inline]
    pub fn linear_gain(&self) -> f32 {
        if self.muted {
            0.0
        } else {
            10.0_f32.powf(self.gain_db / 20.0)
        }
    }

    #[inline]
    pub fn envelope_at(&self, local_sample: u64) -> f32 {
        let dur = self.duration_samples();
        if dur == 0 || self.muted {
            return 0.0;
        }
        let mut gain = self.linear_gain();

        if self.fade_in_samples > 0 && local_sample < self.fade_in_samples {
            let t = (local_sample as f32 / self.fade_in_samples as f32).clamp(0.0, 1.0);
            gain *= eval_fade_curve(self.fade_curve, t);
        }

        if self.fade_out_samples > 0 {
            let fade_start = dur.saturating_sub(self.fade_out_samples);
            if local_sample >= fade_start {
                let rem = dur.saturating_sub(local_sample);
                let t = (rem as f32 / self.fade_out_samples as f32).clamp(0.0, 1.0);
                gain *= eval_fade_curve(self.fade_curve, t);
            }
        }
        gain
    }
}

#[inline]
pub fn eval_fade_curve(curve: FadeCurve, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    match curve {
        FadeCurve::Linear => t,
        FadeCurve::Logarithmic => {
            // Concave logarithmic feel: fast initial rise, smooth top
            if t <= 0.0 {
                0.0
            } else {
                (1.0 + 9.0 * t).log10()
            }
        }
        FadeCurve::SCurve => 0.5 * (1.0 - (std::f32::consts::PI * t).cos()),
    }
}

/// Immutable versioned Edit Decision List snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct EdlState {
    pub version: u64,
    pub sample_rate: u32,
    pub clips: Vec<ClipSegment>,
}

impl EdlState {
    pub fn new_single_source(source_id: u64, sample_rate: u32, total_samples: u64) -> Self {
        Self {
            version: 1,
            sample_rate,
            clips: vec![ClipSegment {
                id: 1,
                source_id,
                source_start_sample: 0,
                source_end_sample: total_samples,
                timeline_pos_sample: 0,
                gain_db: 0.0,
                fade_in_samples: 0,
                fade_out_samples: 0,
                fade_curve: FadeCurve::SCurve,
                muted: false,
                crossfade_in_samples: 0,
            }],
        }
    }

    pub fn total_timeline_samples(&self) -> u64 {
        self.clips
            .iter()
            .map(|c| c.timeline_end_sample())
            .max()
            .unwrap_or(0)
    }

    /// Finds the active clip containing `timeline_sample` via binary search.
    #[inline]
    pub fn find_clip_at(&self, timeline_sample: u64) -> Option<usize> {
        let idx = self
            .clips
            .partition_point(|c| c.timeline_pos_sample <= timeline_sample);
        if idx == 0 {
            return None;
        }
        let candidate = idx - 1;
        if timeline_sample < self.clips[candidate].timeline_end_sample() {
            Some(candidate)
        } else {
            None
        }
    }

    /// Computes `[source_sample, envelope_gain]` + optional equal-power crossfade blend from the
    /// previous clip's trailing tail when `crossfade_in_samples > 0`.
    #[inline]
    pub fn sample_instructions_at(
        &self,
        timeline_sample: u64,
    ) -> Option<(usize, u64, f32, Option<(u64, u64, f32)>)> {
        let clip_idx = self.find_clip_at(timeline_sample)?;
        let clip = &self.clips[clip_idx];
        let local = timeline_sample - clip.timeline_pos_sample;
        let src_sample = clip.source_start_sample + local;
        let mut env = clip.envelope_at(local);

        let xfade_len = clip.crossfade_in_samples.min(clip.duration_samples());
        if xfade_len > 0 && local < xfade_len && clip_idx > 0 {
            let prev = &self.clips[clip_idx - 1];
            // Check that prev clip ends right at clip.timeline_pos_sample
            if !prev.muted && prev.timeline_end_sample() == clip.timeline_pos_sample {
                let t = (local as f32 + 0.5) / xfade_len as f32;
                let angle = t.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2;
                let gain_in = angle.sin();
                let gain_out = angle.cos();
                env *= gain_in;
                // Sample trailing audio from prev clip's source_end_sample + local (or clamped to end)
                let prev_tail_sample = prev.source_end_sample.saturating_add(local);
                let prev_gain = prev.linear_gain() * gain_out;
                return Some((
                    clip_idx,
                    src_sample,
                    env,
                    Some((prev.source_id, prev_tail_sample, prev_gain)),
                ));
            }
        }
        Some((clip_idx, src_sample, env, None))
    }
}

/// Manages immutable EDL snapshots with infinite Undo/Redo history.
pub struct EdlHistory {
    current: Arc<EdlState>,
    undo_stack: Vec<Arc<EdlState>>,
    redo_stack: Vec<Arc<EdlState>>,
    next_clip_id: u64,
    next_version: u64,
}

impl EdlHistory {
    pub fn new(initial: EdlState) -> Self {
        let max_id = initial.clips.iter().map(|c| c.id).max().unwrap_or(0);
        let ver = initial.version;
        Self {
            current: Arc::new(initial),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_clip_id: max_id + 1,
            next_version: ver + 1,
        }
    }

    pub fn snapshot(&self) -> Arc<EdlState> {
        Arc::clone(&self.current)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_clip_id;
        self.next_clip_id += 1;
        id
    }

    fn commit(&mut self, mut next: EdlState) {
        next.clips.sort_by_key(|c| c.timeline_pos_sample);
        next.version = self.next_version;
        self.next_version += 1;
        let prev = std::mem::replace(&mut self.current, Arc::new(next));
        self.undo_stack.push(prev);
        self.redo_stack.clear();
    }

    pub fn undo(&mut self) -> Option<Arc<EdlState>> {
        let prev = self.undo_stack.pop()?;
        let cur = std::mem::replace(&mut self.current, prev);
        self.redo_stack.push(cur);
        Some(Arc::clone(&self.current))
    }

    pub fn redo(&mut self) -> Option<Arc<EdlState>> {
        let next = self.redo_stack.pop()?;
        let cur = std::mem::replace(&mut self.current, next);
        self.undo_stack.push(cur);
        Some(Arc::clone(&self.current))
    }

    /// Splits any clip spanning `split_sample` into two adjacent clips.
    pub fn razor_split(&mut self, split_sample: u64) -> bool {
        let cur = Arc::clone(&self.current);
        let Some(idx) = cur.find_clip_at(split_sample) else {
            return false;
        };
        let target = &cur.clips[idx];
        if split_sample <= target.timeline_pos_sample
            || split_sample >= target.timeline_end_sample()
        {
            return false;
        }
        let offset = split_sample - target.timeline_pos_sample;
        let mut left = target.clone();
        left.source_end_sample = left.source_start_sample + offset;
        left.fade_out_samples = 0;

        let mut right = target.clone();
        right.id = self.alloc_id();
        right.source_start_sample = target.source_start_sample + offset;
        right.timeline_pos_sample = split_sample;
        right.fade_in_samples = 0;
        right.crossfade_in_samples = 0;

        let mut next = (*cur).clone();
        next.clips.splice(idx..=idx, [left, right]);
        self.commit(next);
        true
    }

    /// Trims a clip's start and/or end cleanly and clamps fades within its new duration.
    pub fn trim_clip(
        &mut self,
        clip_id: u64,
        new_source_start: u64,
        new_source_end: u64,
        new_timeline_pos: u64,
    ) -> bool {
        if new_source_end <= new_source_start {
            return false;
        }
        let mut next = (*self.current).clone();
        let Some(clip) = next.clips.iter_mut().find(|c| c.id == clip_id) else {
            return false;
        };
        clip.source_start_sample = new_source_start;
        clip.source_end_sample = new_source_end;
        clip.timeline_pos_sample = new_timeline_pos;
        let dur = clip.duration_samples();
        clip.fade_in_samples = clip.fade_in_samples.min(dur);
        clip.fade_out_samples = clip.fade_out_samples.min(dur);
        self.commit(next);
        true
    }

    /// Deletes a clip and shifts all subsequent clips left by its duration (ripple delete).
    pub fn ripple_delete_clip(&mut self, clip_id: u64) -> bool {
        let cur = Arc::clone(&self.current);
        let Some(idx) = cur.clips.iter().position(|c| c.id == clip_id) else {
            return false;
        };
        let removed = &cur.clips[idx];
        let gap = removed.duration_samples();
        let removed_pos = removed.timeline_pos_sample;

        let mut next = (*cur).clone();
        next.clips.remove(idx);
        for c in &mut next.clips {
            if c.timeline_pos_sample > removed_pos {
                c.timeline_pos_sample = c.timeline_pos_sample.saturating_sub(gap);
            }
        }
        self.commit(next);
        true
    }

    /// Ripple-deletes an arbitrary timeline range `[range_start, range_end)` in O(N),
    /// slicing partial clips and shifting everything to the right seamlessly.
    pub fn ripple_delete_range(&mut self, range_start: u64, range_end: u64) -> bool {
        if range_end <= range_start {
            return false;
        }
        self.apply_autocut_ripple(&[(range_start, range_end)], 0)
    }

    /// Duplicates a clip right after its end, shifting subsequent clips right.
    pub fn duplicate_clip(&mut self, clip_id: u64) -> Option<u64> {
        let cur = Arc::clone(&self.current);
        let idx = cur.clips.iter().position(|c| c.id == clip_id)?;
        let orig = cur.clips[idx].clone();
        let dur = orig.duration_samples();
        let insert_pos = orig.timeline_end_sample();

        let new_id = self.alloc_id();
        let mut dup = orig;
        dup.id = new_id;
        dup.timeline_pos_sample = insert_pos;
        dup.crossfade_in_samples = 0;

        let mut next = (*cur).clone();
        for c in &mut next.clips {
            if c.timeline_pos_sample >= insert_pos {
                c.timeline_pos_sample += dur;
            }
        }
        next.clips.push(dup);
        self.commit(next);
        Some(new_id)
    }

    pub fn set_clip_gain(&mut self, clip_id: u64, gain_db: f32) -> bool {
        let mut next = (*self.current).clone();
        let Some(clip) = next.clips.iter_mut().find(|c| c.id == clip_id) else {
            return false;
        };
        clip.gain_db = gain_db.clamp(-48.0, 24.0);
        self.commit(next);
        true
    }

    pub fn set_clip_fades(
        &mut self,
        clip_id: u64,
        fade_in_samples: u64,
        fade_out_samples: u64,
        fade_curve: FadeCurve,
    ) -> bool {
        let mut next = (*self.current).clone();
        let Some(clip) = next.clips.iter_mut().find(|c| c.id == clip_id) else {
            return false;
        };
        let dur = clip.duration_samples();
        clip.fade_in_samples = fade_in_samples.min(dur);
        clip.fade_out_samples = fade_out_samples.min(dur);
        clip.fade_curve = fade_curve;
        self.commit(next);
        true
    }

    pub fn toggle_clip_mute(&mut self, clip_id: u64) -> bool {
        let mut next = (*self.current).clone();
        let Some(clip) = next.clips.iter_mut().find(|c| c.id == clip_id) else {
            return false;
        };
        clip.muted = !clip.muted;
        self.commit(next);
        true
    }

    /// Applies an arbitrary batch of timeline cut intervals `[(start, end), ...]` as an O(N + M)
    /// non-destructive Ripple Delete EDL transform with equal-power micro-crossfades.
    pub fn apply_autocut_ripple(
        &mut self,
        cuts: &[(u64, u64)],
        crossfade_samples: u64,
    ) -> bool {
        if cuts.is_empty() {
            return false;
        }
        let sorted_cuts = merge_intervals(cuts);
        if sorted_cuts.is_empty() {
            return false;
        }

        let cur = Arc::clone(&self.current);
        let mut out_clips = Vec::with_capacity(cur.clips.len() + sorted_cuts.len());
        let mut cut_idx = 0usize;
        let mut timeline_cursor: u64 = 0;

        // Preserve any intentional pre-first-clip gap if not cut
        let mut prev_orig_end: u64 = 0;

        for clip in &cur.clips {
            let clip_start = clip.timeline_pos_sample;
            let clip_end = clip.timeline_end_sample();

            // Advance timeline cursor by un-cut empty gap between previous clip and this clip
            if clip_start > prev_orig_end {
                let kept_gap = kept_gap_length(prev_orig_end, clip_start, &sorted_cuts);
                timeline_cursor += kept_gap;
            }
            prev_orig_end = prev_orig_end.max(clip_end);

            while cut_idx < sorted_cuts.len() && sorted_cuts[cut_idx].1 <= clip_start {
                cut_idx += 1;
            }

            let mut seg_cursor = clip_start;
            let mut j = cut_idx;
            let mut is_first_piece_of_clip = true;

            while j < sorted_cuts.len() && sorted_cuts[j].0 < clip_end {
                let (c_start, c_end) = sorted_cuts[j];
                if c_start > seg_cursor {
                    let kept_end = c_start.min(clip_end);
                    let len = kept_end - seg_cursor;
                    let src_offset = seg_cursor - clip_start;
                    let new_id = if is_first_piece_of_clip {
                        is_first_piece_of_clip = false;
                        clip.id
                    } else {
                        self.alloc_id()
                    };
                    let mut piece = clip.clone();
                    piece.id = new_id;
                    piece.source_start_sample = clip.source_start_sample + src_offset;
                    piece.source_end_sample = piece.source_start_sample + len;
                    piece.timeline_pos_sample = timeline_cursor;
                    piece.fade_in_samples = if src_offset == 0 {
                        clip.fade_in_samples.min(len)
                    } else {
                        0
                    };
                    piece.fade_out_samples = if kept_end == clip_end {
                        clip.fade_out_samples.min(len)
                    } else {
                        0
                    };
                    piece.crossfade_in_samples = if src_offset > 0 {
                        crossfade_samples.min(len)
                    } else {
                        clip.crossfade_in_samples.min(len)
                    };
                    out_clips.push(piece);
                    timeline_cursor += len;
                }
                seg_cursor = seg_cursor.max(c_end);
                if c_end >= clip_end {
                    break;
                }
                j += 1;
            }

            if seg_cursor < clip_end {
                let len = clip_end - seg_cursor;
                let src_offset = seg_cursor - clip_start;
                let new_id = if is_first_piece_of_clip {
                    clip.id
                } else {
                    self.alloc_id()
                };
                let mut piece = clip.clone();
                piece.id = new_id;
                piece.source_start_sample = clip.source_start_sample + src_offset;
                piece.source_end_sample = piece.source_start_sample + len;
                piece.timeline_pos_sample = timeline_cursor;
                piece.fade_in_samples = if src_offset == 0 {
                    clip.fade_in_samples.min(len)
                } else {
                    0
                };
                piece.fade_out_samples = clip.fade_out_samples.min(len);
                piece.crossfade_in_samples = if src_offset > 0 {
                    crossfade_samples.min(len)
                } else {
                    clip.crossfade_in_samples.min(len)
                };
                out_clips.push(piece);
                timeline_cursor += len;
            }
        }

        let mut next = (*cur).clone();
        next.clips = out_clips;
        self.commit(next);
        true
    }

    /// Splits clips at cut boundaries and marks the cut segments `muted = true` without shifting timeline positions.
    pub fn apply_autocut_split_and_mute(
        &mut self,
        cuts: &[(u64, u64)],
        crossfade_samples: u64,
    ) -> bool {
        if cuts.is_empty() {
            return false;
        }
        let sorted_cuts = merge_intervals(cuts);
        if sorted_cuts.is_empty() {
            return false;
        }

        let cur = Arc::clone(&self.current);
        let mut out_clips = Vec::with_capacity(cur.clips.len() + sorted_cuts.len() * 2);
        let mut cut_idx = 0usize;

        for clip in &cur.clips {
            let clip_start = clip.timeline_pos_sample;
            let clip_end = clip.timeline_end_sample();
            while cut_idx < sorted_cuts.len() && sorted_cuts[cut_idx].1 <= clip_start {
                cut_idx += 1;
            }

            let mut seg_cursor = clip_start;
            let mut j = cut_idx;
            let mut first = true;

            while j < sorted_cuts.len() && sorted_cuts[j].0 < clip_end {
                let (c_start, c_end) = sorted_cuts[j];
                if c_start > seg_cursor {
                    let kept_end = c_start.min(clip_end);
                    let len = kept_end - seg_cursor;
                    let src_off = seg_cursor - clip_start;
                    let id = if first {
                        first = false;
                        clip.id
                    } else {
                        self.alloc_id()
                    };
                    out_clips.push(ClipSegment {
                        id,
                        source_id: clip.source_id,
                        source_start_sample: clip.source_start_sample + src_off,
                        source_end_sample: clip.source_start_sample + src_off + len,
                        timeline_pos_sample: seg_cursor,
                        gain_db: clip.gain_db,
                        fade_in_samples: if src_off == 0 {
                            clip.fade_in_samples.min(len)
                        } else {
                            crossfade_samples.min(len)
                        },
                        fade_out_samples: crossfade_samples.min(len),
                        fade_curve: clip.fade_curve,
                        muted: clip.muted,
                        crossfade_in_samples: 0,
                    });
                }

                let m_start = c_start.max(seg_cursor);
                let m_end = c_end.min(clip_end);
                if m_end > m_start {
                    let len = m_end - m_start;
                    let src_off = m_start - clip_start;
                    let id = if first {
                        first = false;
                        clip.id
                    } else {
                        self.alloc_id()
                    };
                    out_clips.push(ClipSegment {
                        id,
                        source_id: clip.source_id,
                        source_start_sample: clip.source_start_sample + src_off,
                        source_end_sample: clip.source_start_sample + src_off + len,
                        timeline_pos_sample: m_start,
                        gain_db: clip.gain_db,
                        fade_in_samples: 0,
                        fade_out_samples: 0,
                        fade_curve: clip.fade_curve,
                        muted: true,
                        crossfade_in_samples: 0,
                    });
                }

                seg_cursor = m_end;
                if c_end >= clip_end {
                    break;
                }
                j += 1;
            }

            if seg_cursor < clip_end {
                let len = clip_end - seg_cursor;
                let src_off = seg_cursor - clip_start;
                let id = if first { clip.id } else { self.alloc_id() };
                out_clips.push(ClipSegment {
                    id,
                    source_id: clip.source_id,
                    source_start_sample: clip.source_start_sample + src_off,
                    source_end_sample: clip.source_start_sample + src_off + len,
                    timeline_pos_sample: seg_cursor,
                    gain_db: clip.gain_db,
                    fade_in_samples: if src_off == 0 {
                        clip.fade_in_samples.min(len)
                    } else {
                        crossfade_samples.min(len)
                    },
                    fade_out_samples: clip.fade_out_samples.min(len),
                    fade_curve: clip.fade_curve,
                    muted: clip.muted,
                    crossfade_in_samples: 0,
                });
            }
        }

        let mut next = (*cur).clone();
        next.clips = out_clips;
        self.commit(next);
        true
    }
}

pub fn merge_intervals(intervals: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut cleaned: Vec<(u64, u64)> = intervals
        .iter()
        .copied()
        .filter(|(s, e)| e > s)
        .collect();
    if cleaned.is_empty() {
        return cleaned;
    }
    cleaned.sort_by_key(|x| x.0);
    let mut merged = Vec::with_capacity(cleaned.len());
    let mut cur = cleaned[0];
    for &(s, e) in &cleaned[1..] {
        if s <= cur.1 {
            cur.1 = cur.1.max(e);
        } else {
            merged.push(cur);
            cur = (s, e);
        }
    }
    merged.push(cur);
    merged
}

fn kept_gap_length(gap_start: u64, gap_end: u64, sorted_cuts: &[(u64, u64)]) -> u64 {
    let mut cursor = gap_start;
    let mut kept = 0u64;
    for &(cs, ce) in sorted_cuts {
        if ce <= cursor {
            continue;
        }
        if cs >= gap_end {
            break;
        }
        if cs > cursor {
            kept += cs - cursor;
        }
        cursor = cursor.max(ce.min(gap_end));
    }
    if cursor < gap_end {
        kept += gap_end - cursor;
    }
    kept
}
