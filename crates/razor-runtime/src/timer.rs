//! 1 ms timer resolution on Windows while playback runs. Without it, timed waits (the engine
//! thread sleeping until the next frame boundary) round up to the 15.6 ms system tick, so
//! frames go up late by as much as half a frame at 30 fps. Since Windows 10 2004 this only
//! affects this process.

pub struct FineTimer {
    _private: (),
}

#[cfg(windows)]
#[link(name = "winmm")]
unsafe extern "system" {
    fn timeBeginPeriod(period: u32) -> u32;
    fn timeEndPeriod(period: u32) -> u32;
}

impl FineTimer {
    pub fn new() -> FineTimer {
        #[cfg(windows)]
        unsafe {
            timeBeginPeriod(1);
        }
        FineTimer { _private: () }
    }
}

impl Default for FineTimer {
    fn default() -> Self {
        FineTimer::new()
    }
}

impl Drop for FineTimer {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            timeEndPeriod(1);
        }
    }
}
