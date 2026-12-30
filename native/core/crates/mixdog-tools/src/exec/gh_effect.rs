//! What a card asks about a `gh` command the outbound gate holds: a merge, a comment, a publishing, a changed setting, a
//! deletion, or a write whose effect is not known. Wording only: which commands are held, and how strictly, is
//! [`gh_outbound_kind`]'s answer alone.

use mixdog_core_api::domain::approval::ActionKind;

use super::guard::GhApi;
use super::guard::GhCommand;
use super::guard::GhVerb;
use super::guard::asks_help;
use super::guard::gh_outbound_kind;
use super::guard::loose_runs;
use super::guard::program_name;
use super::guard::program_stages;
use super::guard::states_flagged_delete;
use super::plain::is_harmless;
use super::plain::plain_effects;

/// Of several effects the card asks about the gravest; one that is not known comes right after a deletion.
pub(super) const GRAVITY: [ActionKind; 7] =
    [ActionKind::Delete, ActionKind::RemoteWrite, ActionKind::Merge, ActionKind::Setting, ActionKind::Publish, ActionKind::Review, ActionKind::Comment];

/// What the `gh` that `words` run changes, `None` for a read or a help page.
pub(super) fn effect(words: &[String]) -> Option<ActionKind> {
    let args = &words[1..];
    if asks_help(args) {
        return None;
    }
    let command = GhCommand::read(args);
    if command.words == ["api"] {
        return api_effect(&GhApi::read(&args[command.ends[0]..]));
    }
    match (GhVerb::of(&command, args), command.words.as_slice()) {
        (Some(verb), _) if verb.applies(args) => Some(verb.asks),
        (None, [group, action, ..]) if command.sure && is_harmless(group, action) => None,
        _ => Some(ActionKind::RemoteWrite),
    }
}

fn api_effect(api: &GhApi) -> Option<ActionKind> {
    (!api.only_reads()).then(|| request_effect(api))
}

/// What a `gh api` request that writes changes.
pub(super) fn request_effect(api: &GhApi) -> ActionKind {
    let (method, path) = api.request();
    let path: Vec<&str> = path.split('/').filter(|segment| !segment.is_empty()).collect();
    match (method.as_str(), path.as_slice()) {
        ("DELETE", _) => ActionKind::Delete,
        _ if api.is_unknown() => ActionKind::RemoteWrite,
        ("PUT", ["repos", _, _, "pulls", _, "merge"]) | ("POST", ["repos", _, _, "merges"]) => ActionKind::Merge,
        ("POST", ["repos", _, _, "commits" | "issues" | "pulls", _, "comments"] | ["repos", _, _, "pulls", _, "comments", _, "replies"]) => ActionKind::Comment,
        ("POST", ["repos", _, _, "pulls", _, "reviews"] | ["repos", _, _, "pulls", _, "reviews", _, "events"]) => ActionKind::Review,
        ("POST", ["repos", _, _, "releases"] | ["gists"]) | ("PATCH", ["repos", _, _, "releases", _]) => ActionKind::Publish,
        ("PATCH", ["repos", _, _] | ["orgs", _] | ["user"])
        | (
            "PATCH" | "POST" | "PUT",
            ["repos", _, _, "autolinks" | "collaborators" | "environments" | "hooks" | "keys" | "labels" | "rulesets" | "topics", ..]
            | ["repos", _, _, "branches", _, "protection", ..]
            | ["repos", _, _, "actions", "permissions" | "secrets" | "variables", ..],
        ) => ActionKind::Setting,
        _ => ActionKind::RemoteWrite,
    }
}

/// What the card asks about `command`, `None` where the gate holds nothing. A comment or a review it judges as one asks as one.
/// A command whose words are not certain in every shell of `shells` asks as a deletion where the words of one of its `gh` state
/// one, and otherwise as a write whose effect is not known.
pub(crate) fn gh_question(command: &str, shells: &[bool]) -> Option<ActionKind> {
    let judged = gh_outbound_kind(command, shells)?;
    if judged != ActionKind::Delete {
        return Some(judged);
    }
    let effects = match shells.iter().map(|&powershell| plain_effects(command, powershell)).collect::<Option<Vec<_>>>() {
        Some(plain) => plain.concat(),
        None => {
            let states_delete = |words: &Vec<String>| words.first().is_some_and(|word| program_name(word) == "gh") && effect(words) == Some(ActionKind::Delete);
            let stages = shells.iter().flat_map(|&powershell| program_stages(command, "gh", powershell));
            vec![if states_flagged_delete(command) || stages.chain(loose_runs(command)).any(|words| states_delete(&words)) {
                ActionKind::Delete
            } else {
                ActionKind::RemoteWrite
            }]
        }
    };
    Some(GRAVITY.into_iter().find(|kind| effects.contains(kind)).unwrap_or(ActionKind::RemoteWrite))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A held command asks what it does; the gate judges every one of them as strictly as a deletion, except a plain comment or
    /// review.
    #[test]
    fn a_held_gh_command_asks_what_it_does() {
        use ActionKind::{Comment, Delete, Merge, Publish, RemoteWrite, Review, Setting};
        for (command, question) in [
            ("gh pr merge 7 --squash", Merge),
            ("gh pr merge 7 --delete-branch", Merge),
            ("gh pr merge $n", Merge),
            ("gh pr view 7 && gh pr merge 7 && gh pr comment 7 -b done", Merge),
            ("gh api -X PUT repos/o/r/pulls/4/merge", Merge),
            ("gh api repos/o/r/issues/3/comments -f body=hi", Comment),
            ("gh api -X POST repos/o/r/pulls/4/reviews -f event=APPROVE", Review),
            ("gh api repos/o/r/releases -f tag_name=v1", Publish),
            ("gh release create v1 --notes 'merge fixes'", Publish),
            ("gh api -X PATCH repos/o/r -F has_wiki=false", Setting),
            ("gh api --method PUT repos/o/r/branches/main/protection --input p.json", Setting),
            ("gh api repos/o/r/dispatches -f event_type=x", RemoteWrite),
            ("gh api -X PATCH repos/o/r/issues/3 -f state=closed", RemoteWrite),
            ("gh api graphql -f query='mutation { deleteIssue }'", RemoteWrite),
            ("gh api repos/o/r/issues/3/comments $flags -f body=hi", RemoteWrite),
            ("bash -c 'gh pr merge 7'", RemoteWrite),
            ("gh pr merge 7; gh api repos/o/r/dispatches -f event_type=x", RemoteWrite),
            ("gh repo delete o/r --yes", Delete),
            ("gh release delete v1 # old", Delete),
            ("gh release delete-asset v1 a.zip", Delete),
            ("gh repo deploy-key delete 5", Delete),
            ("gh issue delete 5; gh pr merge 7", Delete),
            ("gh api -X DELETE repos/o/r/issues/comments/5", Delete),
            ("gh pr close 7 --delete-branch", Delete),
            ("gh pr close 7 -d", Delete),
            ("gh pr comment 7 --delete-last --yes", Delete),
            ("bash -c 'gh issue comment 7 --delete-last'", Delete),
            ("gh pr close $n -d", Delete),
            ("gh pr list --json number | ConvertFrom-Json | ForEach-Object { gh pr close $_.number -d }", Delete),
            ("gh pr list --json number --jq '.[].number' | xargs -I{} gh pr close {} -d", Delete),
            ("bash -c 'gh pr close 7 -d'", Delete),
            ("cmd /c \"gh pr close 7 -d\"", Delete),
            ("echo \"$(gh pr close 7 -d)\"", Delete),
            ("gh api -X DELETE repos/o/r/issues/comments/$id", Delete),
            ("gh api -X DELETE repos/{owner}/{repo}/releases/1", Delete),
            ("gh api repos/{owner}/{repo}/releases/1 -X DELETE", Delete),
            ("gh api -X DELETE \"repos/$r/releases/1\"", Delete),
            ("gh --repo=o/r repo delete o/r --yes", Delete),
            ("gh release -R o/r delete v1", Delete),
            ("gh api -iX DELETE repos/o/r/releases/1", Delete),
            ("gh api -iXDELETE repos/o/r/releases/1", Delete),
            ("bash -c 'gh repo delete o/r --yes'", Delete),
            ("bash -c 'gh api --method=DELETE repos/o/r'", Delete),
            ("gh release list --json tagName --jq '.[].tagName' | xargs -I{} gh release delete {} --yes", Delete),
            ("$x=gh repo delete o/r --yes", Delete),
            ("gh api -H 'X-HTTP-Method-Override: DELETE' -X POST repos/o/r/issues/3/comments -f body=hi", RemoteWrite),
            ("gh api --unheard-of x repos/o/r/issues/3/comments -f body=hi", RemoteWrite),
            ("gh api graphql -f query='query { x }' -f=query='mutation { y }'", RemoteWrite),
        ] {
            for shells in [&[false][..], &[true], &[true, false]] {
                assert_eq!(gh_outbound_kind(command, shells), Some(Delete), "judged: {command:?} {shells:?}");
                assert_eq!(gh_question(command, shells), Some(question), "{command:?} {shells:?}");
            }
        }
        for (command, question) in [
            ("gh pr comment 7 -b 'please merge'", Some(Comment)),
            ("gh pr review 7 --approve", Some(Review)),
            ("gh pr list --state merged", None),
            ("gh release create v1", None),
            ("gh pr close 7", None),
        ] {
            assert_eq!(gh_question(command, &[true]), question, "{command:?}");
            assert_eq!(gh_outbound_kind(command, &[true]), question, "{command:?}");
        }
    }
}
