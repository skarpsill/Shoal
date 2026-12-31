mod output_selection {
    use super::super::super::{
        device::host_display_name,
        AudioSettings, OutputDevice,
        OutputPath::{self, *},
    };

    #[test]
    fn output_path_direct_and_dop() {
        for path in [AlsaHw, Asio, WasapiExclusive, CoreAudioHog] {
            assert!(path.is_direct() && path.allows_dop());
        }
        for path in [AlsaPlugin, WasapiShared, CoreAudioShared, Unknown] {
            assert!(!path.is_direct() && !path.allows_dop());
        }
    }

    #[test]
    fn device_key_roundtrip_and_legacy() {
        let device = |path, id: &str| OutputDevice {
            host_id: "wasapi".into(),
            raw_name: "DAC".into(),
            display_name: "DAC".into(),
            is_default: false,
            interface_id: id.into(),
            path,
        };
        let mut list = [
            device(WasapiShared, "a"),
            device(WasapiExclusive, "a"),
            device(WasapiShared, "b"),
        ];
        let mut settings = AudioSettings::default();
        assert_eq!(settings.device_index(&list), None);
        settings.device_key = "wasapi|DAC".into();
        assert_eq!(settings.device_index(&list), Some(1));
        settings.device_key = list[2].key();
        assert_eq!(settings.device_key, "wasapi|wasapi_shared|b");
        list.swap(0, 2);
        list[0].raw_name = "Renamed".into();
        assert_eq!(settings.device_index(&list), Some(0));
        assert_eq!(settings.device_index(&list[1..]), None);
        assert_eq!(device(WasapiShared, "").key(), "wasapi|wasapi_shared|DAC");
    }

    #[test]
    fn dop_gate_uses_path() {
        assert!(WasapiShared.dop_error().unwrap().contains("системный"));
        assert!(AlsaHw.dop_error().is_none());
        assert!(Asio.dop_error().is_none());
    }

    #[test]
    fn host_display_labels() {
        for (host, id, path) in [
            ("alsa", "hw:1", AlsaHw),
            ("alsa", "plughw:1", AlsaPlugin),
            ("alsa", "default", AlsaPlugin),
            ("wasapi", "id", WasapiShared),
            ("coreaudio", "id", CoreAudioShared),
            ("asio", "id", Asio),
            ("other", "id", Unknown),
        ] {
            assert_eq!(OutputPath::from_host(host, id, "DAC"), path);
            assert!(host_display_name(path, "DAC").starts_with(path.label()));
            assert_eq!(serde_json::to_value(path).unwrap(), path.key());
        }
    }
}

#[test]
fn wasapi_shared_fallback_keeps_endpoint_and_never_allows_dop() {
    use super::super::{OutputDevice, OutputPath};
    let shared = OutputDevice {
        host_id: "wasapi".into(),
        raw_name: "DAC".into(),
        display_name: "WASAPI shared · DAC".into(),
        interface_id: "endpoint-a".into(),
        path: OutputPath::WasapiShared,
        is_default: true,
    };
    let exclusive = shared.wasapi_variant(OutputPath::WasapiExclusive).unwrap();
    assert_eq!(exclusive.key(), "wasapi|wasapi_exclusive|endpoint-a");
    assert!(!exclusive.is_default);
    assert!(exclusive.is_direct());
    assert!(exclusive.display_name.starts_with("WASAPI exclusive"));
    let fallback = exclusive.wasapi_variant(OutputPath::WasapiShared).unwrap();
    assert_eq!(fallback.key(), shared.key());
    assert!(!fallback.path.allows_dop());
    assert!(!fallback.is_direct());
    assert_eq!(fallback.display_name, shared.display_name);
    let mut unknown = shared;
    unknown.interface_id.clear();
    assert!(unknown
        .wasapi_variant(OutputPath::WasapiExclusive)
        .is_none());
}

#[test]
fn coreaudio_hog_variant_preserves_uid_and_gates_dop() {
    use super::super::{OutputDevice, OutputPath};
    let shared = OutputDevice {
        host_id: "coreaudio".into(),
        raw_name: "USB DAC".into(),
        display_name: "CoreAudio shared · USB DAC".into(),
        is_default: true,
        interface_id: "uid-123".into(),
        path: OutputPath::CoreAudioShared,
    };
    let hog = shared
        .coreaudio_variant(OutputPath::CoreAudioHog)
        .expect("hog variant");
    assert_eq!(hog.interface_id, "uid-123");
    assert_eq!(hog.key(), "coreaudio|core_audio_hog|uid-123");
    assert!(hog.is_direct() && hog.path.allows_dop());
    assert!(!hog.is_default);
    assert!(hog.display_name.starts_with("CoreAudio hog"));
    let back = hog
        .coreaudio_variant(OutputPath::CoreAudioShared)
        .expect("shared variant");
    assert_eq!(back.key(), shared.key());
    assert!(!back.is_direct() && !back.path.allows_dop());
    let mut no_uid = shared;
    no_uid.interface_id.clear();
    assert!(no_uid.coreaudio_variant(OutputPath::CoreAudioHog).is_none());
}

#[cfg(windows)]
#[test]
#[ignore = "Requires an idle WASAPI endpoint; plays quiet demo audio"]
fn wasapi_exclusive_output_smoke() {
    use super::super::{list_output_devices, AudioEngine, AudioSettings, OutputPath};
    let devices = list_output_devices();
    let endpoint = std::env::var("SHOAL_TEST_ENDPOINT").ok();
    let selected = devices
        .iter()
        .find(|d| {
            d.path == OutputPath::WasapiExclusive
                && endpoint.as_ref().is_none_or(|id| id == &d.interface_id)
        })
        .expect("No matching WASAPI exclusive endpoint");
    let demo = crate::model::Library::new_demo();
    let mut settings = AudioSettings::default();
    settings.volume.level_db = -32.0;
    let engine = AudioEngine::start_with_settings(
        demo.track(1).unwrap(),
        Some(selected),
        0.0,
        &settings,
        true,
        0.0,
    )
    .unwrap();
    assert_eq!(
        engine.info().path,
        OutputPath::WasapiExclusive,
        "{:?}",
        engine.info().path_fallback
    );
    std::thread::sleep(std::time::Duration::from_millis(600));
    assert_eq!(engine.stream_failure(), None);
    assert!(engine.position_secs() > 0.0);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "Requires an idle CoreAudio endpoint; plays quiet demo audio"]
fn coreaudio_hog_output_smoke() {
    use super::super::{list_output_devices, AudioEngine, AudioSettings, OutputPath};
    let devices = list_output_devices();
    let wanted = std::env::var("SHOAL_TEST_ENDPOINT").ok();
    let selected = devices
        .iter()
        .find(|d| {
            d.path == OutputPath::CoreAudioHog
                && wanted.as_ref().is_none_or(|id| id == &d.interface_id)
        })
        .expect("No matching CoreAudio hog endpoint");
    let demo = crate::model::Library::new_demo();
    let mut settings = AudioSettings::default();
    settings.volume.level_db = -32.0;
    let engine = AudioEngine::start_with_settings(
        demo.track(1).unwrap(),
        Some(selected),
        0.0,
        &settings,
        true,
        0.0,
    )
    .unwrap();
    assert_eq!(
        engine.info().path,
        OutputPath::CoreAudioHog,
        "{:?}",
        engine.info().path_fallback
    );
    std::thread::sleep(std::time::Duration::from_millis(600));
    assert_eq!(engine.stream_failure(), None);
    assert!(engine.position_secs() > 0.0);
}
