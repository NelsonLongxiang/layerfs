//! Publish after verifying that the driver released all live handles.
use crate::dispatch::table::{
    a, call, opt, Call,
    Kind::{Name, Text},
    MESSAGE,
};
use crate::dispatch::{Context, Form, Policy, CALLER};
use layerfs_home::reply::outcome::Outcome;
use layerfs_protocol::sdk::SdkValue;

const FORM: Form = Form::of(
    &["commit", "attempt"],
    &["unchanged", "merged", "warning"],
    &[
        "commit",
        "attempt",
        "unchanged",
        "merged",
        "warning",
        "outcome",
        "branch",
        "parent",
        "root",
        "message",
        "created_at",
    ],
);

pub(super) const CALL: Call = call(
    "workspace",
    "commit",
    &[a("workspace", Text)],
    &[MESSAGE, opt("attempt", Name)],
    "publish a writable WinFsp Workspace to its Branch after closing all files",
    run,
)
.policy(Policy::Workspace("workspace"))
.form(&FORM)
.saves();

fn run(context: &mut Context<'_>, args: &SdkValue) -> Outcome {
    let (home, events) = context.parts();
    layerfs_workspace::winfsp::commit(
        home,
        events,
        args.get_text("workspace").unwrap_or_default(),
        args.get_text("message"),
        args.get_text(CALLER).unwrap_or_default(),
        args.get_text("attempt"),
    )
}
