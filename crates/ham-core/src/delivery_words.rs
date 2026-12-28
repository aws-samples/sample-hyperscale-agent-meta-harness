//! The words of a delivery that the delivery crate (the zip, the export's message) and run-session (the run card, the pull request) both write.

/// `3731` as `1h 2m 11s`; the units that are zero at the front are left out.
pub fn wall_time(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    match (h, m) {
        (0, 0) => format!("{s}s"),
        (0, _) => format!("{m}m {s}s"),
        _ => format!("{h}h {m}m {s}s"),
    }
}

/// `text` as a block quote, every line (an empty one as a bare `>`).
pub fn quote(text: &str) -> String {
    text.trim_end_matches(['\n', '\r'])
        .lines()
        .map(|l| {
            let l = l.trim_end_matches('\r');
            if l.is_empty() {
                ">".to_string()
            } else {
                format!("> {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Issue 1223 (finding 15): the sentence on the merge commits of a flattened run, in the export's message and on the run card. It says what is
/// counted: the merges of the judged range (the export record's `merges`), which for a follow-up can include earlier runs' merges.
pub fn merge_sentence(merges: u64) -> String {
    let (commits, their) = if merges == 1 {
        ("1 merge commit".to_string(), "its")
    } else {
        (format!("{merges} merge commits"), "their")
    };
    format!(
        "The commits the export was judged over held {commits}; for a follow-up those of earlier runs judged with it count too. The \
         export keeps none of {their} ancestry, so the merged changes arrive as changes of this one commit."
    )
}

/// Issue 1340: the sentence that says why the run's commits were not kept, for a reason word of the export's record (`historyNotKept`), in the
/// zip's EVIDENCE.md and on the run card. An unknown word gets the sentence without a reason.
pub fn reason_sentence(word: &str) -> String {
    let why = match word {
        "setting" => "the stage's setting HAMH_SECRET_REPAIR_HISTORY is flatten",
        "no-record" => {
            "it had no record of where the scan found the flagged strings in this run's commits"
        }
        "merges" => "the run's commits hold a merge commit",
        "spans" => "it could not find the exact bytes of every flagged string",
        "time" => "too little time was left to rewrite the commits and scan them again",
        "message" => {
            "a commit message or author line holds a flagged string or a trailer line that the harness writes"
        }
        "tree-differs" => {
            "replacing the flagged strings would change the final tree the run tested, or a flagged string is in a path"
        }
        "scan" => "the rewritten commits did not pass the delivery checks again",
        "error" => "an error stopped the rewrite of the commits",
        "bundle-size" => "the rewritten commits made a bundle over the size limit",
        "interrupted" => "an earlier attempt to rewrite the commits did not finish",
        _ => return "The harness did not keep the run's commits.".to_string(),
    };
    format!("The harness did not keep the run's commits because {why}.")
}
