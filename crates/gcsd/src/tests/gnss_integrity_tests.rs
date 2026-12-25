use super::gnss_integrity_json;
use mav_core::mavlink::dialects::all::{
    GNSS_INTEGRITY_DATA, GpsAuthenticationState, GpsJammingState, GpsRaimState, GpsSpoofingState,
    GpsSystemErrorFlags,
};

fn base() -> GNSS_INTEGRITY_DATA {
    GNSS_INTEGRITY_DATA {
        system_errors: GpsSystemErrorFlags::empty(),
        raim_hfom: 120,
        raim_vfom: 240,
        id: 1,
        authentication_state: GpsAuthenticationState::GPS_AUTHENTICATION_STATE_OK,
        jamming_state: GpsJammingState::GPS_JAMMING_STATE_NOT_JAMMED,
        spoofing_state: GpsSpoofingState::GPS_SPOOFING_STATE_NOT_SPOOFED,
        raim_state: GpsRaimState::GPS_RAIM_STATE_OK,
        corrections_quality: 8,
        system_status_summary: 9,
        gnss_signal_quality: 7,
        post_processing_quality: 6,
    }
}

#[test]
fn maps_all_fields_with_raw_numeric_values() {
    let mut d = base();
    d.id = 2;
    d.jamming_state = GpsJammingState::GPS_JAMMING_STATE_DETECTED;
    d.spoofing_state = GpsSpoofingState::GPS_SPOOFING_STATE_MITIGATED;
    d.authentication_state = GpsAuthenticationState::GPS_AUTHENTICATION_STATE_ERROR;
    d.raim_state = GpsRaimState::GPS_RAIM_STATE_FAILED;
    d.system_errors = GpsSystemErrorFlags::GPS_SYSTEM_ERROR_ANTENNA
        | GpsSystemErrorFlags::GPS_SYSTEM_ERROR_CPU_OVERLOAD;
    let v = gnss_integrity_json(&d);
    assert_eq!(v["type"], "gnss.integrity");
    assert_eq!(v["available"], true);
    assert_eq!(v["id"], 2);
    assert_eq!(v["jamming_state"], 3);
    assert_eq!(v["spoofing_state"], 2);
    assert_eq!(v["authentication_state"], 2);
    assert_eq!(v["raim_state"], 3);
    assert_eq!(v["system_errors"], 8 | 32);
    assert_eq!(v["raim_hfom"], 120);
    assert_eq!(v["raim_vfom"], 240);
    assert_eq!(v["corrections_quality"], 8);
    assert_eq!(v["system_status_summary"], 9);
    assert_eq!(v["gnss_signal_quality"], 7);
    assert_eq!(v["post_processing_quality"], 6);
}

#[test]
fn preserves_unknown_states_and_unavailable_sentinels() {
    let mut d = base();
    d.jamming_state = GpsJammingState::GPS_JAMMING_STATE_UNKNOWN;
    d.spoofing_state = GpsSpoofingState::GPS_SPOOFING_STATE_UNKNOWN;
    d.authentication_state = GpsAuthenticationState::GPS_AUTHENTICATION_STATE_UNKNOWN;
    d.raim_state = GpsRaimState::GPS_RAIM_STATE_UNKNOWN;
    d.raim_hfom = u16::MAX;
    d.raim_vfom = u16::MAX;
    d.corrections_quality = 255;
    d.system_status_summary = 255;
    d.gnss_signal_quality = 255;
    d.post_processing_quality = 255;
    let v = gnss_integrity_json(&d);
    for key in [
        "jamming_state",
        "spoofing_state",
        "authentication_state",
        "raim_state",
        "system_errors",
    ] {
        assert_eq!(v[key], 0, "{key} must stay 0 (UNKNOWN/no error)");
    }
    assert_eq!(v["raim_hfom"], 65535);
    assert_eq!(v["raim_vfom"], 65535);
    for key in [
        "corrections_quality",
        "system_status_summary",
        "gnss_signal_quality",
        "post_processing_quality",
    ] {
        assert_eq!(v[key], 255, "{key} must keep the 255 sentinel");
    }
}

#[test]
fn every_enum_variant_keeps_its_wire_value() {
    let jamming = [
        (GpsJammingState::GPS_JAMMING_STATE_UNKNOWN, 0u8),
        (GpsJammingState::GPS_JAMMING_STATE_NOT_JAMMED, 1),
        (GpsJammingState::GPS_JAMMING_STATE_MITIGATED, 2),
        (GpsJammingState::GPS_JAMMING_STATE_DETECTED, 3),
    ];
    for (state, want) in jamming {
        let mut d = base();
        d.jamming_state = state;
        assert_eq!(gnss_integrity_json(&d)["jamming_state"], want);
    }
    let spoofing = [
        (GpsSpoofingState::GPS_SPOOFING_STATE_UNKNOWN, 0u8),
        (GpsSpoofingState::GPS_SPOOFING_STATE_NOT_SPOOFED, 1),
        (GpsSpoofingState::GPS_SPOOFING_STATE_MITIGATED, 2),
        (GpsSpoofingState::GPS_SPOOFING_STATE_DETECTED, 3),
    ];
    for (state, want) in spoofing {
        let mut d = base();
        d.spoofing_state = state;
        assert_eq!(gnss_integrity_json(&d)["spoofing_state"], want);
    }
    let auth = [
        (
            GpsAuthenticationState::GPS_AUTHENTICATION_STATE_UNKNOWN,
            0u8,
        ),
        (
            GpsAuthenticationState::GPS_AUTHENTICATION_STATE_INITIALIZING,
            1,
        ),
        (GpsAuthenticationState::GPS_AUTHENTICATION_STATE_ERROR, 2),
        (GpsAuthenticationState::GPS_AUTHENTICATION_STATE_OK, 3),
        (GpsAuthenticationState::GPS_AUTHENTICATION_STATE_DISABLED, 4),
    ];
    for (state, want) in auth {
        let mut d = base();
        d.authentication_state = state;
        assert_eq!(gnss_integrity_json(&d)["authentication_state"], want);
    }
    let raim = [
        (GpsRaimState::GPS_RAIM_STATE_UNKNOWN, 0u8),
        (GpsRaimState::GPS_RAIM_STATE_DISABLED, 1),
        (GpsRaimState::GPS_RAIM_STATE_OK, 2),
        (GpsRaimState::GPS_RAIM_STATE_FAILED, 3),
    ];
    for (state, want) in raim {
        let mut d = base();
        d.raim_state = state;
        assert_eq!(gnss_integrity_json(&d)["raim_state"], want);
    }
}

#[test]
fn system_error_bitflags_are_preserved() {
    let bits = [
        (
            GpsSystemErrorFlags::GPS_SYSTEM_ERROR_INCOMING_CORRECTIONS,
            1u32,
        ),
        (GpsSystemErrorFlags::GPS_SYSTEM_ERROR_CONFIGURATION, 2),
        (GpsSystemErrorFlags::GPS_SYSTEM_ERROR_SOFTWARE, 4),
        (GpsSystemErrorFlags::GPS_SYSTEM_ERROR_ANTENNA, 8),
        (GpsSystemErrorFlags::GPS_SYSTEM_ERROR_EVENT_CONGESTION, 16),
        (GpsSystemErrorFlags::GPS_SYSTEM_ERROR_CPU_OVERLOAD, 32),
        (GpsSystemErrorFlags::GPS_SYSTEM_ERROR_OUTPUT_CONGESTION, 64),
    ];
    for (flag, want) in bits {
        let mut d = base();
        d.system_errors = flag;
        assert_eq!(gnss_integrity_json(&d)["system_errors"], want);
    }
    let mut d = base();
    d.system_errors = GpsSystemErrorFlags::from_bits_retain(0x8000_0001);
    assert_eq!(gnss_integrity_json(&d)["system_errors"], 0x8000_0001u32);
}
