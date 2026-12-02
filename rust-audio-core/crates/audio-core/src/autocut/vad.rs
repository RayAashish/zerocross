use crate::EngineError;
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use std::path::Path;
use tract_onnx::prelude::*;

type RunnableVadModel = SimplePlan<TypedFact, Box<dyn TypedOp>, Graph<TypedFact, Box<dyn TypedOp>>>;

pub struct SileroVadRunner {
    plan: RunnableVadModel,
}

impl SileroVadRunner {
    /// Attempts to load `silero_vad.onnx` via tract-onnx. Never fails silently: returns
    /// `(Option<Self>, status_message)` and logs diagnostic details cleanly.
    pub fn try_load(model_path: Option<&Path>) -> (Option<Self>, String) {
        let Some(path) = model_path else {
            let msg = "Silero VAD model path not provided; falling back to Adaptive DSP mode".to_string();
            log::warn!("{}", msg);
            return (None, msg);
        };

        if !path.exists() {
            let msg = format!(
                "Silero VAD ONNX asset missing at {}; falling back to Adaptive DSP mode",
                path.display()
            );
            log::warn!("{}", msg);
            return (None, msg);
        }

        match Self::load_internal(path) {
            Ok(runner) => {
                let msg = format!("Silero VAD ONNX loaded cleanly ({})", path.display());
                log::info!("{}", msg);
                (Some(runner), msg)
            }
            Err(e) => {
                let msg = format!(
                    "Silero VAD ONNX initialization failed ({}); falling back to Adaptive DSP mode",
                    e
                );
                log::error!("{}", msg);
                (None, msg)
            }
        }
    }

    fn load_internal(path: &Path) -> anyhow::Result<Self> {
        let mut model = tract_onnx::onnx().model_for_path(path)?;
        // Silero VAD v5 expects input [1, 576] (64 context + 512 samples @ 16kHz),
        // recurrent state [2, 1, 128], and scalar sample rate i64.
        model.set_input_fact(0, f32::fact([1, 576]).into())?;
        model.set_input_fact(1, f32::fact([2, 1, 128]).into())?;
        model.set_input_fact(
            2,
            InferenceFact::dt_shape(i64::datum_type(), &[] as &[usize]),
        )?;
        let plan = model.into_optimized()?.into_runnable()?;
        Ok(Self { plan })
    }

    /// Runs Silero VAD across stereo interleaved audio at `src_sample_rate` (resampling to 16 kHz
    /// via `rubato` if needed) and outputs one speech probability `[0.0, 1.0]` per 10ms hop frame.
    pub fn infer_10ms_probabilities(
        &self,
        stereo_interleaved: &[f32],
        src_sample_rate: u32,
        num_10ms_frames: usize,
    ) -> Result<Vec<f32>, EngineError> {
        let total_src_frames = stereo_interleaved.len() / 2;
        if total_src_frames == 0 || num_10ms_frames == 0 {
            return Ok(vec![0.0; num_10ms_frames]);
        }

        let mut mono = Vec::with_capacity(total_src_frames);
        for frame in stereo_interleaved.chunks_exact(2) {
            mono.push(0.5 * (frame[0] + frame[1]));
        }

        let mono_16k = if src_sample_rate == 16_000 {
            mono
        } else {
            resample_mono_sinc(&mono, src_sample_rate, 16_000)?
        };

        // Silero VAD v5: 512-sample chunks (32ms) with 64-sample context prefix
        const CHUNK: usize = 512;
        const CTX: usize = 64;
        let mut state = tract_ndarray::Array3::<f32>::zeros((2, 1, 128));
        let sr_tensor = tract_ndarray::arr0(16000_i64).into_tensor();

        let num_chunks = (mono_16k.len() + CHUNK - 1) / CHUNK;
        let mut chunk_probs = Vec::with_capacity(num_chunks);
        let mut prev_ctx = [0.0_f32; CTX];

        for c in 0..num_chunks {
            let start = c * CHUNK;
            let mut input_arr = tract_ndarray::Array2::<f32>::zeros((1, CTX + CHUNK));
            for i in 0..CTX {
                input_arr[[0, i]] = prev_ctx[i];
            }
            for i in 0..CHUNK {
                let idx = start + i;
                let s = if idx < mono_16k.len() { mono_16k[idx] } else { 0.0 };
                input_arr[[0, CTX + i]] = s;
                if i >= CHUNK - CTX {
                    prev_ctx[i - (CHUNK - CTX)] = s;
                }
            }

            let out = self
                .plan
                .run(tvec!(
                    input_arr.into_tensor().into(),
                    state.clone().into_tensor().into(),
                    sr_tensor.clone().into()
                ))
                .map_err(|e| EngineError::Decode {
                    msg: format!("Silero VAD inference error: {}", e),
                })?;

            let prob = *out[0].to_scalar::<f32>().map_err(|e| EngineError::Decode {
                msg: format!("Silero VAD output scalar error: {}", e),
            })?;
            chunk_probs.push(prob.clamp(0.0, 1.0));

            if let Ok(next_state) = out[1].to_array_view::<f32>() {
                if let Ok(shaped) = next_state.into_dimensionality::<tract_ndarray::Ix3>() {
                    state.assign(&shaped);
                }
            }
        }

        // Map 32ms VAD chunks (512 samples @ 16kHz) onto 10ms hop frames (160 samples @ 16kHz)
        let mut frame_probs = Vec::with_capacity(num_10ms_frames);
        for f in 0..num_10ms_frames {
            let center_16k = f * 160 + 160;
            let chunk_idx = (center_16k / CHUNK).min(chunk_probs.len().saturating_sub(1));
            frame_probs.push(chunk_probs[chunk_idx]);
        }
        Ok(frame_probs)
    }
}

pub fn resample_mono_sinc(
    mono: &[f32],
    from_sr: u32,
    to_sr: u32,
) -> Result<Vec<f32>, EngineError> {
    if from_sr == to_sr || mono.is_empty() {
        return Ok(mono.to_vec());
    }
    let ratio = to_sr as f64 / from_sr as f64;
    let params = SincInterpolationParameters {
        sinc_len: 64,
        f_cutoff: 0.92,
        interpolation: SincInterpolationType::Linear,
        oversampling_factor: 128,
        window: WindowFunction::BlackmanHarris2,
    };
    let chunk_size = 1024;
    let mut resampler = SincFixedIn::<f32>::new(ratio, 2.0, params, chunk_size, 1).map_err(|e| {
        EngineError::Decode {
            msg: format!("Rubato resampler init error: {}", e),
        }
    })?;

    let mut out = Vec::with_capacity(((mono.len() as f64) * ratio) as usize + 1024);
    let mut pos = 0usize;
    let mut pad_buf = vec![0.0_f32; chunk_size];

    while pos < mono.len() {
        let avail = (mono.len() - pos).min(chunk_size);
        let slice = if avail == chunk_size {
            &mono[pos..pos + chunk_size]
        } else {
            pad_buf[..avail].copy_from_slice(&mono[pos..pos + avail]);
            pad_buf[avail..].fill(0.0);
            &pad_buf[..]
        };
        let res = resampler.process(&[slice], None).map_err(|e| EngineError::Decode {
            msg: format!("Rubato process error: {}", e),
        })?;
        out.extend_from_slice(&res[0]);
        pos += chunk_size;
    }

    let expected_len = ((mono.len() as f64) * ratio).round() as usize;
    out.truncate(expected_len);
    Ok(out)
}
