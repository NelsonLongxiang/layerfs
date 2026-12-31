//! Attach an existing local task Branch to an unused drive.
use crate::dispatch::table::{
    a, call, opt, Call,
    Kind::{Bool, Name, Project},
};
use crate::dispatch::{Context, Form, Policy};
use layerfs_home::reply::outcome::{refused, Outcome};
use layerfs_protocol::sdk::SdkValue;

const FORM: Form = Form::of(
    &["workspace", "path", "read_only", "commit"],
    &[],
    &[
        "workspace",
        "path",
        "read_only",
        "commit",
        "outcome",
        "project",
        "branch",
        "id",
        "pid",
        "controller_pid",
        "recovered",
        "root",
    ],
);

pub(super) const CALL: Call = call(
    "workspace",
    "mount",
    &[a("project", Project), a("branch", Name)],
    &[opt("host", Bool).required(), opt("writable", Bool)],
    "mount a WinFsp drive on this host (read only by default)",
    run,
)
.form(&FORM)
.policy(Policy::Mount("sandbox", "project"));

fn run(context: &mut Context<'_>, args: &SdkValue) -> Outcome {
    if !args.get_bool("host") {
        return Err(refused("InvalidInput", "a Windows drive requires --host"));
    }
    layerfs_workspace::winfsp::mount(
        &context.home,
        args.get_text("project").unwrap_or_default(),
        args.get_text("branch").unwrap_or_default(),
        args.get_bool("writable"),
    )
}
