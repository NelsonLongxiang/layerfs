//! A Windows drive is owned by exactly one WinFsp service.
mod commit;
mod mount;
mod status;
mod unmount;

use crate::dispatch::Calls;

pub(super) fn calls() -> Calls {
    &[mount::CALL, status::CALL, commit::CALL, unmount::CALL]
}
