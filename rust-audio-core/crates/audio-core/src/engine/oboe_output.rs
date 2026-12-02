#[cfg(target_os = "android")]
mod android_impl {
    use crate::dsp::rack::{AtomicFxParams, AtomicMeterState};
    use crate::engine::prefetch::PrefetchController;
    use crate::engine::renderer::{
        AudioPacket, PlaybackSharedControl, RealtimeCallbackRenderer, RING_PACKET_CAPACITY,
    };
    use oboe::{
        AudioOutputCallback, AudioOutputStreamSafe, AudioStream, AudioStreamAsync,
        AudioStreamBase, AudioStreamBuilder, AudioStreamSafe, DataCallbackResult,
        Error as OboeError, Output, PerformanceMode, SharingMode, Stereo,
    };
    use rtrb::RingBuffer;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    struct CallbackBundle {
        renderer: RealtimeCallbackRenderer,
        ctrl: Arc<PlaybackSharedControl>,
        supervisor_thread: thread::Thread,
    }

    impl AudioOutputCallback for CallbackBundle {
        type FrameType = (f32, Stereo);

        fn on_audio_ready(
            &mut self,
            _stream: &mut dyn AudioOutputStreamSafe,
            audio_data: &mut [(f32, f32)],
        ) -> DataCallbackResult {
            // SAFETY: `(f32, f32)` has identical layout to `[f32; 2]` (2 contiguous f32s)
            let flat = unsafe {
                std::slice::from_raw_parts_mut(
                    audio_data.as_mut_ptr() as *mut f32,
                    audio_data.len() * 2,
                )
            };
            self.renderer.render_callback_frames(flat);
            DataCallbackResult::Continue
        }

        fn on_error_before_close(
            &mut self,
            _stream: &mut dyn AudioOutputStreamSafe,
            error: OboeError,
        ) {
            log::warn!("Oboe stream error before close (route switch / disconnect): {:?}", error);
        }

        fn on_error_after_close(
            &mut self,
            _stream: &mut dyn AudioOutputStreamSafe,
            error: OboeError,
        ) {
            log::warn!(
                "Oboe stream error after close ({:?}); scheduling automatic route recovery",
                error
            );
            self.ctrl.stream_restart_needed.store(true, Ordering::Release);
            self.supervisor_thread.unpark();
        }
    }

    pub struct OboeAudioDriver {
        _stream: Arc<Mutex<Option<AudioStreamAsync<Output, CallbackBundle>>>>,
        shutdown: Arc<AtomicBool>,
        supervisor: Option<JoinHandle<()>>,
        prefetch: Arc<PrefetchController>,
        ctrl: Arc<PlaybackSharedControl>,
    }

    impl OboeAudioDriver {
        pub fn start(
            fx_params: Arc<AtomicFxParams>,
            meters: Arc<AtomicMeterState>,
            ctrl: Arc<PlaybackSharedControl>,
            prefetch: Arc<PrefetchController>,
        ) -> Self {
            let stream_holder: Arc<Mutex<Option<AudioStreamAsync<Output, CallbackBundle>>>> =
                Arc::new(Mutex::new(None));
            let shutdown = Arc::new(AtomicBool::new(false));

            let holder_clone = Arc::clone(&stream_holder);
            let shutdown_clone = Arc::clone(&shutdown);
            let fx_clone = Arc::clone(&fx_params);
            let meters_clone = Arc::clone(&meters);
            let ctrl_clone = Arc::clone(&ctrl);
            let prefetch_clone = Arc::clone(&prefetch);

            let supervisor = thread::Builder::new()
                .name("sonance-oboe-supervisor".to_string())
                .spawn(move || {
                    let current_thread = thread::current();
                    // Initial stream open
                    if let Err(e) = open_and_start_stream(
                        &holder_clone,
                        &fx_clone,
                        &meters_clone,
                        &ctrl_clone,
                        &prefetch_clone,
                        current_thread.clone(),
                    ) {
                        log::error!("Initial Oboe stream startup failed: {:?}", e);
                    }

                    while !shutdown_clone.load(Ordering::Acquire) {
                        if ctrl_clone.stream_restart_needed.swap(false, Ordering::AcqRel) {
                            log::info!("Rebuilding Oboe LowLatency stream after audio route change");
                            if let Ok(mut guard) = holder_clone.lock() {
                                if let Some(mut old) = guard.take() {
                                    let _ = old.stop();
                                    let _ = old.close();
                                }
                            }
                            thread::sleep(Duration::from_millis(40));
                            if let Err(e) = open_and_start_stream(
                                &holder_clone,
                                &fx_clone,
                                &meters_clone,
                                &ctrl_clone,
                                &prefetch_clone,
                                current_thread.clone(),
                            ) {
                                log::error!("Oboe stream recovery retry failed: {:?}", e);
                                ctrl_clone.stream_restart_needed.store(true, Ordering::Release);
                                thread::sleep(Duration::from_millis(200));
                            } else {
                                ctrl_clone.bump_generation_at_current_playhead();
                                prefetch_clone.wake();
                            }
                        }
                        thread::park_timeout(Duration::from_millis(250));
                    }

                    if let Ok(mut guard) = holder_clone.lock() {
                        if let Some(mut old) = guard.take() {
                            let _ = old.stop();
                            let _ = old.close();
                        }
                    }
                })
                .expect("Failed spawning Oboe supervisor thread");

            Self {
                _stream: stream_holder,
                shutdown,
                supervisor: Some(supervisor),
                prefetch,
                ctrl,
            }
        }

        pub fn request_restart(&self) {
            self.ctrl.stream_restart_needed.store(true, Ordering::Release);
            if let Some(h) = &self.supervisor {
                h.thread().unpark();
            }
            self.prefetch.wake();
        }
    }

    impl Drop for OboeAudioDriver {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::Release);
            if let Some(h) = self.supervisor.take() {
                h.thread().unpark();
                let _ = h.join();
            }
        }
    }

    fn open_and_start_stream(
        holder: &Arc<Mutex<Option<AudioStreamAsync<Output, CallbackBundle>>>>,
        fx_params: &Arc<AtomicFxParams>,
        meters: &Arc<AtomicMeterState>,
        ctrl: &Arc<PlaybackSharedControl>,
        prefetch: &Arc<PrefetchController>,
        supervisor_thread: thread::Thread,
    ) -> Result<(), OboeError> {
        let (producer, consumer) = RingBuffer::<AudioPacket>::new(RING_PACKET_CAPACITY);
        prefetch.replace_producer(producer);

        let initial_sr = ctrl.output_sample_rate.load(Ordering::Relaxed);
        let renderer = RealtimeCallbackRenderer::new(
            consumer,
            initial_sr,
            Arc::clone(fx_params),
            Arc::clone(meters),
            Arc::clone(ctrl),
        );

        let bundle = CallbackBundle {
            renderer,
            ctrl: Arc::clone(ctrl),
            supervisor_thread,
        };

        let mut stream = AudioStreamBuilder::default()
            .set_performance_mode(PerformanceMode::LowLatency)
            .set_sharing_mode(SharingMode::Shared)
            .set_format::<f32>()
            .set_channel_count::<Stereo>()
            .set_callback(bundle)
            .open_stream()?;

        let hw_sr = stream.get_sample_rate().max(8000) as u32;
        let burst = stream.get_frames_per_burst();
        let api = stream.get_audio_api();
        ctrl.output_sample_rate.store(hw_sr, Ordering::Release);
        log::info!(
            "Oboe LowLatency stream opened: sample_rate={}Hz, frames_per_burst={}, api={:?}",
            hw_sr,
            burst,
            api
        );

        stream.start()?;
        if let Ok(mut guard) = holder.lock() {
            *guard = Some(stream);
        }
        Ok(())
    }
}

#[cfg(target_os = "android")]
pub use android_impl::OboeAudioDriver;
