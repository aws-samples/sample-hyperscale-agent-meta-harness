# fixtures/rules

## Purpose

Test data of the files `ham rules init` brings up to date. `default-earlier/` holds the 29 earlier texts of `crates/ham-core/assets/default-rules.md`, the ones `ham rules init` replaces when a machine still has one of them unedited. `review-defaults.json` holds every text the default `review.md` has had, the current one last.

## Ownership

Owned by `fixtures/AGENTS.md`. `default-earlier/` is read by `crates/ham-core/tests/rules_history.rs` and `crates/ham/tests/rules_default_refresh.rs`. `review-defaults.json` is read by `crates/ham-core/tests/b1041_review_history.rs`, `crates/ham-core/tests/b1041_review_refresh.rs` and `crates/ham/tests/b1041_review_default_refresh.rs`.

## Local Contracts

- Each file in `default-earlier/` is named `<date>-<commit>-00-my-rules.md.txt`: the date the text became the default and the commit that introduced it. Its bytes are `git show <commit>:crates/ham-core/assets/default-rules.md`. The `.txt` suffix keeps tools from reading it as a live rule.
- The SHA-256 of every file is listed in `crates/ham-core/assets/default-rules.history.json` with the date from its name, and the history lists nothing without a file here. `crates/ham-core/tests/rules_history.rs` checks both directions.
- Every file in `default-earlier/` is a text of the default rules that an earlier `ham` wrote with `ham rules init`. `ham rules init` replaces a copy that was not edited and leaves an edited one alone.
- `fixtures/lifecycle/baseline-rules/00-my-rules.md` is also one of these texts, byte for byte.
- Never edit a file here: it is what an older `ham` wrote.
- `review-defaults.json` has `name` (`review.md`) and `files`, oldest first. Each entry has `date` (the day the text became the default), `commit` (the commit that made it so), `releases` (the versions that carried it), `sha256` and `text`. `text` is the file `ham rules init` of that commit wrote, byte for byte: 107 bytes of frontmatter, then the review prompt of that commit (`DEFAULT_REVIEW_PROMPT` in `crates/harness-protocol/src/direct_review.rs`). The last entry is the current default.
- The SHA-256 of every entry but the last is listed in `crates/ham-core/assets/default-review.history.json` with its date, and that list holds nothing else. `crates/ham-core/tests/b1041_review_history.rs` checks both directions and pins every entry by the hashes read from git (`RECORDED`).
- Three entries name the records folder as it was called before the rename, so the file carries the data marker of the rename's compatibility window among its first lines, as the member `marker` (a JSON file has no comment line).
- Never change or remove an entry of `review-defaults.json`. A new default adds an entry at the end.

## Work Guidance

- When `crates/ham-core/assets/default-rules.md` changes, save the text it replaces here, add its hash and date to `default-rules.history.json`, and set `CURRENT_SHA256` in `crates/ham-core/tests/rules_history.rs` to the new text. `a_change_to_the_default_rules_must_bring_the_text_it_replaces_into_the_history` fails until all three are done.
- When the default review prompt or the frontmatter of `ham_core::rules::default_review_file` changes, add the new file text as a new last entry of `review-defaults.json`, add the SHA-256 and the date of the text it replaces to `crates/ham-core/assets/default-review.history.json`, and add a line to `RECORDED` in `crates/ham-core/tests/b1041_review_history.rs`. Remove nothing. The three keeper tests of that file fail until all three are done.

## Verification

```bash
scripts/cargo-slot.sh cargo nextest run -p ham-core --test all rules_history::
scripts/cargo-slot.sh cargo nextest run -p ham --test all rules_default_refresh::
scripts/cargo-slot.sh cargo nextest run -p ham-core --test all b1041_review_history:: b1041_review_refresh::
scripts/cargo-slot.sh cargo nextest run -p ham --test all b1041_review_default_refresh::
```

## Child DOX Index

None.
