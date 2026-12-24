//! Windows CoreAudio (`IMMDeviceEnumerator`, `IPropertyStore`) endpoint enumeration,
//! Galaxy Buds / virtual cable heuristics, default-render hijack detection, and SysFx inspection.

#![cfg(windows)]

use wasapi::{Device, DeviceEnumerator, Direction, Role};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::STGM_READ;
use windows::Win32::System::Variant::{VT_LPWSTR, VT_UI4};
use windows::core::GUID;

use crate::state_machine::{
    classify_galaxy_buds, classify_virtual_cable, AudioEndpointInfo, EndpointDirection,
    WasapiEnumerationResult,
};

/// `PKEY_AudioEndpoint_Disable_SysFx`: `{1da5d803-d492-4edd-8c23-e0c0ffee7f0e}, 5`
/// Value `1` = SysFx explicitly disabled (`ENDPOINT_SYSFX_DISABLED`); `0` = enabled.
const PKEY_AUDIOENDPOINT_DISABLE_SYSFX: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e),
    pid: 5,
};

/// `PKEY_FX_ModeEffectClsid`: `{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}, 6`
const PKEY_FX_MODE_EFFECT_CLSID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xd04e05a6_594b_4fb6_a80d_01af5eed7d1d),
    pid: 6,
};

/// `PKEY_FX_EndpointEffectClsid`: `{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}, 7`
const PKEY_FX_ENDPOINT_EFFECT_CLSID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xd04e05a6_594b_4fb6_a80d_01af5eed7d1d),
    pid: 7,
};

/// `PKEY_CompositeFX_ModeEffectClsid`: `{d04e05a6-594b-4fb6-a80d-01af5eed7d1d}, 14`
const PKEY_COMPOSITEFX_MODE_EFFECT_CLSID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xd04e05a6_594b_4fb6_a80d_01af5eed7d1d),
    pid: 14,
};

/// Inspects an endpoint's `IPropertyStore` for `PKEY_AudioEndpoint_Disable_SysFx` and
/// registered Windows Voice Clarity / OEM audio enhancement APOs.
///
/// Returns `true` when Windows audio enhancements / SysFx are active on the endpoint
/// (warning the user of potential double-denoising on top of Mic Studio).
pub fn inspect_endpoint_sysfx_enabled(device: &Device) -> bool {
    let imm = device.as_immdevice();
    let Ok(store) = (unsafe { imm.OpenPropertyStore(STGM_READ) }) else {
        return false;
    };

    // Check explicit Disable_SysFx flag first (`1` = disabled, `0` = enabled).
    if let Ok(pv) = unsafe { store.GetValue(&PKEY_AUDIOENDPOINT_DISABLE_SYSFX) } {
        if pv.vt() == VT_UI4 {
            let disabled = u32::try_from(&pv).unwrap_or(0);
            if disabled != 0 {
                return false;
            }
            return true;
        }
    }

    // Fallback: if Disable_SysFx is not explicitly set to 1, check whether a mode/endpoint APO
    // (e.g., Windows Voice Clarity or OEM noise suppression) is attached to the endpoint.
    for key in [
        &PKEY_FX_MODE_EFFECT_CLSID,
        &PKEY_FX_ENDPOINT_EFFECT_CLSID,
        &PKEY_COMPOSITEFX_MODE_EFFECT_CLSID,
    ] {
        if let Ok(pv) = unsafe { store.GetValue(key) } {
            if pv.vt() == VT_LPWSTR {
                let s = pv.to_string();
                if !s.trim().is_empty() {
                    return true;
                }
            } else if !pv.is_empty() {
                return true;
            }
        }
    }

    false
}

/// Queries the endpoint's mix format `(sample_rate_hz, channels)` via `IAudioClient::GetMixFormat()`
/// with fallback to `Device::get_device_format()`.
pub fn query_endpoint_mix_format(device: &Device) -> (u32, u16) {
    if let Ok(client) = device.get_iaudioclient() {
        if let Ok(fmt) = client.get_mixformat() {
            return (fmt.get_samplespersec(), fmt.get_nchannels());
        }
    }
    if let Ok(fmt) = device.get_device_format() {
        return (fmt.get_samplespersec(), fmt.get_nchannels());
    }
    (48_000, 1)
}

/// Enumerates all active Windows WASAPI capture and render endpoints.
pub fn enumerate_endpoints() -> WasapiEnumerationResult {
    let _ = wasapi::initialize_mta();
    let Ok(enumerator) = DeviceEnumerator::new() else {
        return WasapiEnumerationResult::default();
    };

    let default_capture_id = enumerator
        .get_default_device_for_role(Direction::Capture, Role::Communications)
        .or_else(|_| enumerator.get_default_device(Direction::Capture))
        .and_then(|d| d.get_id())
        .ok();

    let default_render_dev = enumerator
        .get_default_device_for_role(Direction::Render, Role::Multimedia)
        .or_else(|_| enumerator.get_default_device(Direction::Render))
        .ok();

    let default_render_id = default_render_dev
        .as_ref()
        .and_then(|d| d.get_id().ok());
    let default_render_name = default_render_dev
        .as_ref()
        .and_then(|d| d.get_friendlyname().ok())
        .unwrap_or_default();
    let default_render_is_virtual_cable = classify_virtual_cable(&default_render_name);

    let mut endpoints = Vec::new();

    for (dir, ep_dir, default_id) in [
        (Direction::Capture, EndpointDirection::Capture, &default_capture_id),
        (Direction::Render, EndpointDirection::Render, &default_render_id),
    ] {
        let Ok(collection) = enumerator.get_device_collection(dir) else {
            continue;
        };
        let Ok(count) = collection.get_nbr_devices() else {
            continue;
        };
        for idx in 0..count {
            let Ok(dev) = collection.get_device_at_index(idx) else {
                continue;
            };
            let Ok(id) = dev.get_id() else {
                continue;
            };
            let friendly_name = dev.get_friendlyname().unwrap_or_else(|_| id.clone());
            let (sample_rate_hz, channels) = query_endpoint_mix_format(&dev);
            let is_default = default_id.as_deref() == Some(id.as_str());
            let is_galaxy_buds = classify_galaxy_buds(&friendly_name);
            let is_virtual_cable = classify_virtual_cable(&friendly_name);
            let sysfx_enabled = if ep_dir == EndpointDirection::Capture {
                inspect_endpoint_sysfx_enabled(&dev)
            } else {
                false
            };

            endpoints.push(AudioEndpointInfo {
                id,
                friendly_name,
                direction: ep_dir,
                is_default,
                sample_rate_hz,
                channels,
                is_galaxy_buds,
                is_virtual_cable,
                sysfx_enabled,
            });
        }
    }

    WasapiEnumerationResult {
        endpoints,
        default_render_is_virtual_cable,
        default_render_name,
    }
}

/// Resolves a capture endpoint by explicit ID, falling back to an active Galaxy Buds capture
/// endpoint (if `prefer_galaxy_buds` is true) or the system default communications capture device.
pub fn resolve_capture_device(
    enumerator: &DeviceEnumerator,
    preferred_id: Option<&str>,
    prefer_galaxy_buds: bool,
) -> Option<Device> {
    if let Some(id) = preferred_id.filter(|s| !s.is_empty()) {
        if let Ok(dev) = enumerator.get_device(id) {
            if matches!(dev.get_state(), Ok(wasapi::DeviceState::Active)) {
                return Some(dev);
            }
        }
    }

    if prefer_galaxy_buds {
        if let Ok(col) = enumerator.get_device_collection(Direction::Capture) {
            if let Ok(n) = col.get_nbr_devices() {
                for i in 0..n {
                    if let Ok(dev) = col.get_device_at_index(i) {
                        if let Ok(name) = dev.get_friendlyname() {
                            if classify_galaxy_buds(&name) {
                                return Some(dev);
                            }
                        }
                    }
                }
            }
        }
    }

    enumerator
        .get_default_device_for_role(Direction::Capture, Role::Communications)
        .or_else(|_| enumerator.get_default_device(Direction::Capture))
        .ok()
}

/// Resolves a render endpoint by explicit ID, optionally preferring a virtual audio cable
/// (VB-Cable `CABLE Input`, Voicemeeter, etc.) when `prefer_virtual_cable` is true.
pub fn resolve_render_device(
    enumerator: &DeviceEnumerator,
    preferred_id: Option<&str>,
    prefer_virtual_cable: bool,
) -> Option<Device> {
    if let Some(id) = preferred_id.filter(|s| !s.is_empty()) {
        if let Ok(dev) = enumerator.get_device(id) {
            if matches!(dev.get_state(), Ok(wasapi::DeviceState::Active)) {
                return Some(dev);
            }
        }
    }

    if prefer_virtual_cable {
        if let Ok(col) = enumerator.get_device_collection(Direction::Render) {
            if let Ok(n) = col.get_nbr_devices() {
                for i in 0..n {
                    if let Ok(dev) = col.get_device_at_index(i) {
                        if let Ok(name) = dev.get_friendlyname() {
                            if classify_virtual_cable(&name) {
                                return Some(dev);
                            }
                        }
                    }
                }
            }
        }
    }

    enumerator
        .get_default_device_for_role(Direction::Render, Role::Multimedia)
        .or_else(|_| enumerator.get_default_device(Direction::Render))
        .ok()
}
