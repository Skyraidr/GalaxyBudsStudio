//! Windows WASAPI shared-mode capture/render engine with Bluetooth HFP/LE Audio
//! hot-swap recovery.
//!
//! Phase 1 stub: defines state-machine skeleton only. Phase 3 will wire `wasapi-rs`,
//! MMCSS `Pro Audio`, SPSC `ringbuf`, and `IMMNotificationClient` recovery.

use dsp_core::DspParams;

/// Lifecycle state for the decoupled capture/render audio engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineState {
    Stopped,
    Running,
    RecoveringCapture,
}

/// Phase 1 stub handle for the Windows WASAPI audio bridge.
#[derive(Debug)]
pub struct WasapiEngine {
    state: EngineState,
    params: DspParams,
}

impl Default for WasapiEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl WasapiEngine {
    pub fn new() -> Self {
        Self {
            state: EngineState::Stopped,
            params: DspParams::default(),
        }
    }

    pub fn state(&self) -> EngineState {
        self.state
    }

    pub fn update_params(&mut self, params: DspParams) {
        self.params = params;
    }

    pub fn params(&self) -> DspParams {
        self.params
    }
}
