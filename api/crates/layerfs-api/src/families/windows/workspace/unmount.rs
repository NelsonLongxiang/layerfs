//! Release the drive and permanently discard any uncommitted changes.
use crate::dispatch::table::{a, call, Call, Kind::Text};
use crate::dispatch::{Context, Form, Policy};
use layerfs_home::reply::outcome::Outcome;
use layerfs_protocol::sdk::SdkValue;
const FORM: Form = Form::of(
    &["outcome", "unmounted"],
    &[],
    &["outcome", "unmounted", "workspace"],
);

pub(super) const CALL: Call = call(
    "workspace",
    "unmount",
    &[a("workspace", Text)],
    &[],
    "release the drive and permanently discard any uncommitted changes",
    run,
)
.form(&FORM)
.policy(Policy::Workspace("workspace"));

fn run(context: &mut Context<'_>, args: &SdkValue) -> Outcome {
    layerfs_workspace::winfsp::unmount(
        &context.home,
        args.get_text("workspace").unwrap_or_default(),
    )
}
