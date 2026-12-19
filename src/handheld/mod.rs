// SPDX-License-Identifier: Apache-2.0
//! 3DOS adapters for the shared interpreter and Win32 runtime.
macro_rules! eprintln {
    ($($token:tt)*) => {
        three_dos::debug_log(format_args!("{}\n", format_args!($($token)*)))
    };
}

macro_rules! println { ($($token:tt)*) => { eprintln!($($token)*) }; }

pub mod fs;
pub mod io;
pub mod memory;

pub(crate) mod prelude {
    pub(crate) use super::path::{HostPath as _, HostString as _};
    pub(crate) use crate::handheld as std;
    pub(crate) use alloc::{
        borrow::ToOwned,
        boxed::Box,
        string::{String, ToString},
        vec::Vec,
    };
    pub(crate) use num_traits::Float as _;
}

pub use alloc::rc;
pub use core::{array, cell, cmp, error, f64, fmt, iter, mem, ops, ptr, result, slice};
pub mod collections {
    pub use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
    pub use hashbrown::{HashMap, HashSet};
}

pub mod path {
    use super::{fs, io};
    use alloc::borrow::Cow;
    pub use typed_path::{
        Utf8UnixComponent as Component, Utf8UnixPath as Path, Utf8UnixPathBuf as PathBuf,
    };

    pub trait HostPath {
        fn is_dir(&self) -> bool;
        fn is_file(&self) -> bool;
        fn exists(&self) -> bool;
        fn canonicalize(&self) -> io::Result<PathBuf>;
        fn as_os_str(&self) -> &str;
        fn display(&self) -> &str;
        fn to_string_lossy(&self) -> Cow<'_, str>;
    }

    impl HostPath for Path {
        fn is_dir(&self) -> bool {
            fs::metadata(self).is_ok_and(|m| m.is_dir())
        }
        fn is_file(&self) -> bool {
            fs::metadata(self).is_ok_and(|m| !m.is_dir())
        }
        fn exists(&self) -> bool {
            fs::metadata(self).is_ok()
        }
        fn canonicalize(&self) -> io::Result<PathBuf> {
            fs::metadata(self)?;
            Ok(self.normalize())
        }
        fn as_os_str(&self) -> &str {
            self.as_str()
        }
        fn display(&self) -> &str {
            self.as_str()
        }
        fn to_string_lossy(&self) -> Cow<'_, str> {
            Cow::Borrowed(self.as_str())
        }
    }

    pub trait HostString {
        fn to_str(&self) -> Option<&str>;
        fn to_string_lossy(&self) -> Cow<'_, str>;
    }
    impl HostString for str {
        fn to_str(&self) -> Option<&str> {
            Some(self)
        }
        fn to_string_lossy(&self) -> Cow<'_, str> {
            Cow::Borrowed(self)
        }
    }
}

pub mod sync {
    pub use core::sync::atomic;
    pub use spin::{Mutex, MutexGuard};
    pub struct OnceLock<T>(spin::Once<T>);
    impl<T> OnceLock<T> {
        pub const fn new() -> Self {
            Self(spin::Once::new())
        }
        pub fn get_or_init(&self, f: impl FnOnce() -> T) -> &T {
            self.0.call_once(f)
        }
    }
    pub type Once = OnceLock<()>;
    impl Once {
        pub fn call_once(&self, f: impl FnOnce()) {
            self.get_or_init(f);
        }
    }
}

pub mod time {
    pub use core::time::Duration;

    // Only the ARM11 foreground owns the Win32 clock. The player UI
    // continues to use the free-running SDK timer while the game is paused.
    static mut LAST_US: u32 = 0;
    static mut CLOCK_US: u64 = 0;
    static mut PAUSED: bool = false;

    pub(super) fn set_paused(paused: bool) {
        Instant::now();
        unsafe { PAUSED = paused };
    }

    #[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq)]
    pub struct Instant(Duration);
    impl Instant {
        pub fn now() -> Self {
            let us = three_dos::time_us();
            unsafe {
                if !PAUSED {
                    CLOCK_US += us.wrapping_sub(LAST_US) as u64;
                }
                LAST_US = us;
                Self(Duration::from_micros(CLOCK_US))
            }
        }
        pub fn duration_since(self, old: Self) -> Duration {
            self.0.saturating_sub(old.0)
        }
        pub fn elapsed(&self) -> Duration {
            Self::now().duration_since(*self)
        }
    }
    impl core::ops::Add<Duration> for Instant {
        type Output = Self;
        fn add(self, t: Duration) -> Self {
            Self(self.0 + t)
        }
    }
}
pub mod thread {
    pub fn sleep(duration: core::time::Duration) {
        let start = super::time::Instant::now();
        while start.elapsed() < duration {
            core::hint::spin_loop();
        }
    }
}

pub mod env {
    use alloc::string::String;
    pub fn var(_: &str) -> Result<String, ()> {
        Err(())
    }
    pub fn var_os(_: &str) -> Option<String> {
        None
    }
}
impl core::ops::AddAssign<time::Duration> for time::Instant {
    fn add_assign(&mut self, duration: time::Duration) {
        *self = *self + duration;
    }
}

#[cfg(feature = "aot")]
mod aot;
mod display;
mod input;
mod panel;
mod player;
mod pointer;
pub(crate) mod text;
