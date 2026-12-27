/// Reference cadence for headless samples and legacy frame-based animation.
/// BP procedure deadlines use the shared millisecond clock.
pub(crate) const NATIVE_TICK_MS: u64 = 16;

/// Convert a native millisecond duration to engine ticks.
///
/// A non-positive duration is immediate. Positive durations are rounded up so
/// the target value is reached no earlier than the script requested.
pub(crate) fn duration_ms_to_ticks(duration_ms: i32) -> u32 {
    if duration_ms <= 0 {
        return 0;
    }
    (duration_ms as u32).div_ceil(NATIVE_TICK_MS as u32)
}

/// Convert a wall-clock delta into target-style engine elapsed time.
///
/// sub_499290 treats a wall-clock jump larger than dword_503DE8 (initially
/// 500, Sys81:04 sets 50..=60000) as a pause and subtracts the whole gap
/// from its pause-adjusted clock.
///
/// Normal GUI frames advance by their actual integer-millisecond delta. A gap
/// larger than the threshold is a pause and contributes no engine time.
pub(crate) fn normalize_engine_elapsed_ms(elapsed_ms: u64, threshold_ms: u32) -> u64 {
    if elapsed_ms > u64::from(threshold_ms) {
        0
    } else {
        elapsed_ms
    }
}

/// Console suspension resets the host clock explicitly. A slow software
/// effect is still an active frame; bound its delta so repeated slow frames
/// cannot be discarded as pause gaps and freeze the effect's completion timer.
#[cfg(any(test, console_backend))]
pub(crate) fn console_engine_elapsed_ms(elapsed_ms: u64, threshold_ms: u32) -> u64 {
    elapsed_ms.min(u64::from(threshold_ms))
}

/// On PS Vita, motion managers (`mtnmngr._bp`) iterate once per 4 ms of
/// `GetTickCount()` delta. Clamping a single frame's engine clock jump to at
/// most 64 ms (4 native 16 ms ticks / 16 motion ticks) keeps normal 15–60 FPS
/// playback 1:1 with wall time while preventing a one-off CG/audio load hitch
/// from triggering a self-sustaining catch-up spiral on the 444 MHz CPU.
#[cfg(any(test, target_os = "vita"))]
pub(crate) const VITA_MAX_ENGINE_STEP_MS: u64 = 64;

#[cfg(any(test, target_os = "vita"))]
pub(crate) fn vita_engine_elapsed_ms(elapsed_ms: u64, threshold_ms: u32) -> u64 {
    elapsed_ms
        .min(u64::from(threshold_ms))
        .min(VITA_MAX_ENGINE_STEP_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_native_durations_remain_milliseconds() {
        assert_eq!(duration_ms_to_ticks(0), 0);
        assert_eq!(duration_ms_to_ticks(1), 1);
        assert_eq!(duration_ms_to_ticks(15), 1);
        assert_eq!(duration_ms_to_ticks(16), 1);
        assert_eq!(duration_ms_to_ticks(17), 2);
        assert_eq!(duration_ms_to_ticks(32), 2);
        assert_eq!(duration_ms_to_ticks(250), 16);
    }

    #[test]
    fn long_wall_clock_gap_is_treated_as_pause() {
        assert_eq!(normalize_engine_elapsed_ms(0, 500), 0);
        assert_eq!(normalize_engine_elapsed_ms(16, 500), 16);
        assert_eq!(normalize_engine_elapsed_ms(17, 500), 17);
        assert_eq!(normalize_engine_elapsed_ms(500, 500), 500);
        assert_eq!(normalize_engine_elapsed_ms(501, 500), 0);
        assert_eq!(normalize_engine_elapsed_ms(5_000, 500), 0);
    }

    #[test]
    fn slow_console_frames_keep_timed_procedures_advancing() {
        for threshold in [50, 500, 60_000] {
            let elapsed = console_engine_elapsed_ms(u64::from(threshold) + 2_000, threshold);
            assert_eq!(
                normalize_engine_elapsed_ms(elapsed, threshold),
                u64::from(threshold)
            );
            assert_eq!(console_engine_elapsed_ms(16, threshold), 16);
        }
    }

    #[test]
    fn vita_frame_step_caps_catchup_without_altering_normal_frames() {
        assert_eq!(vita_engine_elapsed_ms(16, 500), 16);
        assert_eq!(vita_engine_elapsed_ms(33, 500), 33);
        assert_eq!(vita_engine_elapsed_ms(64, 500), 64);
        assert_eq!(vita_engine_elapsed_ms(433, 500), 64);
        assert_eq!(vita_engine_elapsed_ms(433, 50), 50);
    }
}

#[cfg(test)]
mod scheduler_tests {
    use super::super::*;
    use crate::script::parse_bp_program;

    fn engine(bytes: &[u8]) -> RuntimeEngine {
        let manager = ResourceManager::open_game(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut vm = crate::Vm::new();
        vm.start(&parse_bp_program(None, bytes));
        RuntimeEngine {
            encoding: Default::default(),
            pending_api_profile: None,
            vm,
            api: RuntimeTraceApi::new(manager),
            options: crate::VmRunOptions::default(),
            last_report: None,
        }
    }

    #[test]
    fn waits_chain_inside_one_host_interval_without_advancing_past_it() {
        let mut runtime = engine(&[
            0, 5, 0, 0, 0, 0, 0x80, 0x5c, 0, 7, 0, 0, 0, 0, 0x80, 0x5c, 0, 8, 0, 0, 0, 0, 0x80,
            0x5c, 0, 42,
        ]);
        runtime.api.native_system.main_loop_wait_override = 2;
        let report = runtime.run_frame(RuntimeFramePacing::default(), 16, 16);
        assert_eq!(report.scheduler_passes, 3);
        assert_eq!(runtime.vm.next_timer_ms(), Some(6));
        assert_eq!(runtime.api.engine_time_ms, 16);
        assert_eq!(runtime.api.native_system.frame_history.len(), 1);
        runtime.run_frame(RuntimeFramePacing::default(), 5, 5);
        assert_eq!(runtime.vm.next_timer_ms(), Some(1));
        runtime.run_frame(RuntimeFramePacing::default(), 1, 1);
        assert_eq!(runtime.vm.stack.last(), Some(&crate::Value::Int(42)));
        assert_eq!(runtime.api.engine_time_ms, 22);
    }

    #[test]
    fn child_deadlines_use_the_shared_clock_and_wake_before_the_parent() {
        let mut runtime = engine(&[0, 50, 0, 0, 0, 0, 0x80, 0x5c, 0, 9]);
        let child = parse_bp_program(
            Some("timer-child".into()),
            &[
                0, 3, 0, 0, 0, 0, 0x80, 0x5c, 0, 7, 0x80, 0x52, 0, 40, 0, 0, 0, 0, 0x80, 0x5c,
            ],
        );
        runtime
            .vm
            .start_async_program_with_args(
                crate::Value::Program(std::sync::Arc::new(child)),
                Vec::new(),
                false,
            )
            .unwrap();
        runtime.run_frame(RuntimeFramePacing::default(), 16, 16);
        assert_eq!(runtime.api.native_system.main_loop_wait_override, 7);
        assert_eq!(runtime.vm.next_timer_ms(), Some(28));
        assert_eq!(runtime.next_poll_delay_ms(), 7);
        runtime.api.native_system.raster_wait_enabled = 0;
        assert_eq!(runtime.next_poll_delay_ms(), 0);
    }

    #[test]
    fn early_timer_wakes_share_one_animation_sample() {
        let mut runtime = engine(&[0, 5, 0, 0, 0, 0, 0x80, 0x5c, 0, 42]);
        let wake = RuntimeFramePacing {
            between_samples: true,
            has_input: false,
        };
        runtime.run_frame(wake, 1, 1);
        runtime.run_frame(wake, 5, 5);
        assert_eq!(runtime.vm.stack.last(), Some(&crate::Value::Int(42)));
        assert_eq!(runtime.api.native_system.sample_elapsed_ms, 6);
        runtime.run_frame(RuntimeFramePacing::default(), 10, 10);
        assert_eq!(runtime.api.native_system.sample_elapsed_ms, 0);
        assert_eq!(runtime.api.engine_time_ms, 16);
    }

    #[test]
    fn script_idle_delay_survives_a_short_callback_and_input_interrupts_it() {
        let mut runtime = engine(&[0, 30, 0x80, 0x52, 0x80, 0x5f, 0, 42]);
        runtime.run_frame(RuntimeFramePacing::default(), 1, 1);
        let idle = runtime.run_frame(RuntimeFramePacing::default(), 12, 12);
        assert_eq!(idle.scheduler_passes, 0);
        assert_eq!(runtime.next_poll_delay_ms(), 18);
        let input = RuntimeFramePacing {
            between_samples: true,
            has_input: true,
        };
        runtime.run_frame(input, 1, 1);
        assert_eq!(runtime.vm.stack.last(), Some(&crate::Value::Int(42)));
    }

    #[test]
    fn idle_frames_retain_pixels_and_leave_the_redraw_deadline_alone() {
        let mut api = engine(&[0, 1]).api;
        api.screen_width = 2;
        api.screen_height = 2;
        let mut schedule = presentation::FrameSchedule::default();
        let first = schedule.plan(&mut api);
        assert!(first.refresh_scene);
        schedule.commit(first);
        let deadline = api.graph_next_present_ms;
        api.engine_time_ms = u64::from(deadline) + 8;
        assert!(!schedule.plan(&mut api).present);
        assert_eq!(api.graph_next_present_ms, deadline);
        api.graph_redraw_requested = Some(true);
        api.graph_scheduler_enabled = false;
        assert!(!schedule.plan(&mut api).refresh_scene);
        assert_eq!(api.graph_redraw_requested, Some(true));
        api.graph_scheduler_enabled = true;
        let next = schedule.plan(&mut api);
        assert!(next.refresh_scene);
        assert_eq!(api.graph_redraw_requested, None);
        schedule.commit(next);
        api.graph_force_present = 1;
        let repeat = schedule.plan(&mut api);
        assert!(repeat.present && !repeat.refresh_scene);
    }

    #[test]
    fn full_scene_copies_keep_capture_identity_until_overwritten() {
        let mut api = engine(&[0, 1]).api;
        api.screen_width = 2;
        api.screen_height = 2;
        assert!(api.create_native_work_bitmap(10, Some(100)));
        let image = DecodedImage {
            width: 2,
            height: 2,
            rgba: vec![255; 16],
        };
        api.store_runtime_bitmap(11, image.clone(), 1);
        api.composite_graph_bitmap(11, 10, 0, 0, 0x80, 0).unwrap();
        assert!(api.is_scene_capture(11));
        api.replace_graph_bitmap_pixels(11, image);
        assert!(!api.is_scene_capture(11));
        api.composite_graph_bitmap(11, 10, 1, 0, 0x80, 0).unwrap();
        assert!(!api.is_scene_capture(11));
    }
}
