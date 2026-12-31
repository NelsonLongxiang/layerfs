//! Inspect a mounted WinFsp drive and its current base.
use crate::dispatch::table::{a, call, Call, Kind::Text};
use crate::dispatch::{Context, Form, Policy};
use layerfs_home::reply::outcome::Outcome;
use layerfs_protocol::sdk::SdkValue;
const FORM: Form = Form::of(
    &["workspace", "path", "commit", "read_only"],
    &[],
    &[
        "workspace",
        "path",
        "commit",
        "read_only",
        "project",
        "branch",
        "pid",
        "controller_pid",
        "recovered",
        "root",
        "outcome",
        "id",
    ],
);

pub(super) const CALL: Call = call(
    "workspace",
    "status",
    &[a("workspace", Text)],
    &[],
    "inspect a mounted WinFsp drive and its current base",
    run,
)
.form(&FORM)
.policy(Policy::Workspace("workspace"))
.reads();

fn run(context: &mut Context<'_>, args: &SdkValue) -> Outcome {
    layerfs_workspace::winfsp::status(
        &context.home,
        args.get_text("workspace").unwrap_or_default(),
    )
}
