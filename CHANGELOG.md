# Changelog

This file records notable features, architecture updates, and fixes for Hyperscale Agent Meta Harness, starting with version 4.29, the first public release. The layout follows [Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/), with Added, Changed, Deprecated, Removed and Fixed groups appearing only when they contain an entry. Versions appear newest first, with `## [Unreleased]` at the top for changes without a version and version headings dated when the version number increases.

The root `VERSION` file supplies the version shown on every terminal screen as `ham vN.NN | backend vN.NN`, where N is the release line's major number and NN is a two-digit counter. Commands and variables appear under their current names.

## [Unreleased]

## [5.88] - 2027-01-02

### Changed

- Sessions use Go 1.27.5, Node 24.24.0 with npm 11.21.3, PostgreSQL 16.16 (also the offline image `postgres:16`), Valkey 9.0.9, Podman 6.2.1 and Mailpit 1.35.1. Maven stays at 3.9.16. Update the stage.

### Fixed

- A run with finished work no longer ends as stopped because it saved code before its research notes or before its first test. The self-check now names the missed order and does not fail for it. Update `ham`. The update replaces the files of your rules pack that you have not edited.

- When the engine of a run never starts, `ham watch` always exits with code 12. Before, it could exit with 10, the code of a run that is still at work, when the start and the end of the run came at the same moment. Update the stage.

- When the engine program itself cannot start, line endings that Git converts no longer make the run appear as complete. Update the stage.

- When a run moves a submodule to another commit, the delivery holds that change, also when `.gitmodules` sets `ignore = all` or Git hides the change. A commit that exists only inside the submodule and was not pushed is still not delivered. Update the stage.

- If the terminal app cannot read the test report of a blocked run, it stops after three attempts. Open the run again to try again. Update `ham`.

## [5.87] - 2027-01-01

### Added

- Choose the AWS Region of a run's model with `--model-region <region>` or `run.model_region`. `ham models` lists the Regions, and the run card names the one in use. The default is the model's first Region. A Region the model lacks is refused before the start. The run stays in its Region, also when it switches models. Every model has one Region today; the New run screen shows a Region box once a model has more. Update the stage and `ham`.

### Changed

- `ham watch <runId> --once --json` reads just that run, no matter how many runs exist. A page of the run list takes fewer reads on the stage: 103 instead of 302 in a test with 250 active runs. If the stage is busy, it names a wait, and `ham` tries again after that wait or up to twice as long, so that many clients do not come back at once. Update the stage and `ham`.

- `ham runs` and the Runs screen say `session silent since` only when the run also had no event in that time. Update the stage.

- With several backends, `ham runs --json` asks all of them at once whether they are being updated and lists those in `updatingBackends`. It waits at most 5 seconds for this. Before, it asked one backend and waited up to 15 seconds. Update `ham`.

- `ham pr close` reads up to 16 repositories at once instead of one at a time. It prints its progress every 10 seconds on standard error instead of staying silent. Update `ham`.

### Fixed

- On the Runs screen, `<n> need input` stands in front of the note that the stage is being updated. The note no longer hides the count. Update `ham`.

- The card of a blocked run no longer points to an `EVIDENCE.md` file that the run does not have. If the terminal app cannot read the test report of a blocked run, it tries again. Update `ham`.

- When a run's engine ends before it gets your prompt, line endings that Git converts no longer make the run appear as complete. Update the stage.

- If the stage loses track of one message to a run, the messages after it still go out. Update the stage.

## [5.86] - 2026-12-31

### Added

- Choose Codex like Cline and OpenCode: use `--engine codex`, the Engine box in New run, or `default_engine`. It runs GPT models on Bedrock and needs no preview setting. An existing `engine.preview = codex` line does no harm. Update the stage and `ham`.

- Check `ham doctor`, the Runs screen or `ham runs --json` to see that the stage is updating. Running work continues, and a new run may wait or be refused until the update ends. Update the stage and `ham`.

- See the Tests line on the card of a blocked run when a test report exists. Update the stage and `ham`.

### Changed

- `ham costs` and the run card price each model call at its own model and size. After a switch of the model, each part is priced at its own rate. GPT costs show one figure where the engine reports every call. Calls an engine does not report are not counted. Earlier runs read as before. Update the stage and `ham`.

- With `--compute auto`, the default, Rust runs go to a machine with a larger disk when the stage has one. The run says which machine it uses and why, and warns when it stays on the usual one. Choose with `--compute`, or switch this off with `ham config set run.rust_on_instances off`. Update the stage and `ham`.

- See the total score and the recommendation of the risk report on one line in the pull request. The small helper model now scores too and can only raise a score of the fixed rules. A helper list you set for the stage stays as it is. Set `model = "off"` in the policy file to leave the model out. Update the stage.

- An OpenCode run that starts on Claude Fable 5.2 can switch to GPT-6.2 Sol or Astra with `ham say --model`, and back. Its automatic fallbacks can use these models too. Update the stage.

### Fixed

- A Java run is no longer refused because its Maven or Gradle wrapper files (`mvnw`, `gradlew`) equal those of a public example it read. Copied source files are still refused. Update the stage.

- `ham costs` prices the cached input of Claude Sonnet 5.5 on the global route at USD 0.10 per million tokens instead of USD 0.20. Update the stage.

## [5.85] - 2026-12-30

### Added

- Use `ham pr close --older-than <days>` to list older open pull requests of your finished runs (of every finished run if you operate the stage). Add `--yes` to close them or `--repo cc:<name>` to limit the command to one repository. Branches stay in place. Update only `ham`.

- Run `ham doctor` to see which repository of your stage has the most open pull requests. It warns when a repository has 900 or more open pull requests, before the limit of 1,000. Update only `ham`.

### Fixed

- When a repository has 1,000 open pull requests, your run is delivered right away instead of retrying for three minutes. The run card, run list and zip tell you the repository is full, show which branch holds your work, and explain how to close old pull requests. Update your stage and `ham`.

- If a test report does not arrive within ten hours of delivery, the terminal app stops saying it is on the way and points you to `ham pull <runId>`. Update only `ham`.

## [5.84] - 2026-12-29

### Changed

- Runs deliver before the test report is ready, so runs waiting with `--after` start sooner. The terminal app shows results later, and pull requests get a comment. In scripts, `ham watch` ends before results are ready. Use `ham pull <runId>` later for the report. Update the stage and `ham`. Restore report-first delivery with `ham config set run.report_after_delivery off` and restart the terminal app.

- After a stage update, test counts appear only for pytest, run as `python3 -m pytest` or `pytest`, and for `cargo nextest run` (0.9.143 or later). Put the pytest or nextest command on its own line in `.ham/test-command` to see counts. Other commands show no counts, but their exit codes still decide pass or fail.

- Update the stage to spend less time fetching large repositories, checking changes, opening pull requests and packing ZIP files. The delivered ZIP can be larger.

### Fixed

- Update the stage and `ham` so that `ham runs`, `ham watch`, `ham pull` and the terminal app show `did not start` and the reason for runs whose coding agent never started. `ham watch --json` shows `completed: false`, and `ham watch` exits with code 12. Runs already stored as complete still show as complete.

- With reports set to follow delivery, a pull request that merges between attempts gets one test report comment instead of two.

## [5.83] - 2026-12-29

### Added

- To deliver runs before their clean-checkout test reports, so that `--after` runs can start sooner, update both the stage and `ham`, run `ham config set run.report_after_delivery on` and restart the terminal app. The report follows in a `-with-report.zip` file that `ham pull <runId>` downloads when available, and as a comment on the pull request if the run opened one. The setting is off by default.

- Set `ui.decisions_days` to change the seven-day limit for ended runs in `ham decisions`. It accepts 0 to 365 days. Use 0 for no limit.

### Changed

- `ham decisions` now shows only the open decisions you can still act on: those of working runs, and those of runs that ended in the last seven days and have no newer run in their chain. A question repeated along a chain of ended runs appears once, at the newest run. `--all` shows every open decision. A line under the list counts what is left out; JSON uses `notListed`.

## [5.82] - 2026-12-28

### Added

- `ham watch --json` and `ham pull --json` include `observations` when the run has notes. Each observation has `kind` and `text`.

- `ham say <runId> --status` now lists questions without a stored answer. In JSON, those questions have `answer: null`.

- A finished run's card now also names messages that could not be sent or that a session took but never answered for. It does not name messages still waiting when you cancelled the run.

### Changed

- When a message you send with `--next` or `--now` reaches the engine during the goal loop, the count of identical `BLOCKED:` lines starts again. The stop now reads, for example, `Cline reported the same blocker 2 rounds in a row.` Update scripts that match the old wording: `Cline ended 2 rounds in a row with the same last line.`

- For zip runs and pull request runs with `run.delivery_workflow_files` enabled, the delivery note now tells the engine that files go where the request or project wants them before it names the workflow folder.

- The stage now tries most throttled AWS calls up to six times within a few seconds. If it gives up, it names the service and tells you to wait a minute before trying again. Downloads by `ham pull` and `ham clone` now also retry after HTTP 429. For operators, `scripts/teardown.sh` and deploy reads try throttled AWS calls up to five times in all.

### Fixed

- `ham decisions` now lists open decisions on a deployed stage, where the list was always empty before. Update the stage to see the list, and `ham` too to see all of a long one.

- `--skills <dir>` now sends the specified skills even with `--no-rules` or when `run.rules` is off. Previously, the folder was dropped without a word.

- In the terminal app, sending a follow-up clears its text from the message box and restores it if the follow-up does not start. A switch to a model you picked in answer to a question now reads as requested, not as a failure. The pull request description says so too when the last switch was one you asked for.

- After a timeout or server error, the terminal app retries each typed answer on its own every 15 seconds until the service replies, even after you submit a newer answer. Retries continue while the run is on screen and you are signed in.

- Follow-ups now send the full pasted block instead of sometimes sending only a label such as `[Pasted 12 lines]`.

- A draft now keeps the full pasted block when it moves to a retried run. Previously, only the label moved.

## [5.81] - 2026-12-26

### Added

- After five waiting rounds in a row, a goal run reports once when it started waiting.

- The `Tests` line in more reports now names guessed test commands stopped while still building. It also names test commands that did not run because an install could not be read, could not start, or ran out of disk space.

### Changed

- Waiting rounds no longer count toward a goal run's no-progress stop: they change no files, run only known waiting or checking commands such as `sleep` or `gh run watch`, and wait for at least ten seconds and most of their command time. `run.command_grace_minutes` limits how long a command that is still working can hold off this stop. Each such round is a model call you pay for.

- For a zip from release 5.79 or earlier, the `Tests` line omits the finished-command count when the report or the run ran out of time during the last listed command.

- When another route is usable, a run moves on from a route that completes a tool call in each try but soon fails. A completed tool call no longer resets retries by itself: a try with a completed tool call and at least 5 minutes of work resets them unless an idle timeout ended it. With one route, a completed tool call still resets retries.

- If the session that asked a question ends before taking the answer, the next session does not use it. A waiting `ham say`, `ham finish`, `ham try-model`, or `ham new-session` then exits with code 1, where it could previously exit with code 0.

### Fixed

- When a run continues in a second or later session, the end-of-run self-check can now recognize the run's goal card and apply its path limit.

- A goal-card sentence about other settings of the product, such as `Users can keep their other settings.`, no longer lifts the self-check's path limit.

- The terminal app returns a typed answer to its run's message box if the service refuses it, even if another question or run is on screen, or if the run's events show that no session used it. After a timeout or server error, the app says the answer is on its way and resends it until the service replies while the run stays on screen, instead of returning the text at once. Pressing Enter before you can read an updated follow-up panel no longer starts a run.

- A run that has just written a file and then reads it back part by part is less likely to be stopped for lack of progress.

## [5.80] - 2026-12-25

### Added

- `ham say --status`, `ham watch`, `ham finish`, and the terminal app now show whether an answer is waiting, was taken, or reached no session. On an older stage, commands that send an answer still say that it is queued and not acknowledged, and the other views do not show where it is.

- The test report now explains why a command has no result and flags failures caused by a nonzero exit code alone.

### Changed

- `ham say --now` sent between two sessions keeps its wish to interrupt. It goes into the next session's first prompt or, if that prompt has no room, interrupts it.

- `ham say --status` also lists the answers you gave to the run's questions; with `--json` they are lines of another form. In `ham runs --json`, a question with an accepted answer appears as `answeredInput` instead of `needsInput`, and `ham watch --json` moves it from `input.open` to `input.history`. After an accepted `ham finish` the run takes no further message.

- `run.max_interrupts` now applies per session rather than per run. Each session starts counting at 0, and the default is still 5.

- `ham say`, `ham finish`, `ham try-model` and `ham new-session` now exit 0 once a session has taken the answer, even if it has not said what it does with it. An answer no session has taken yet still exits 1. When the service knows that no session can take an answer, it refuses it and says what to do next.

- The test report now skips later commands only while the disk has no room, rather than after the first disk-space failure.

- A completed tool call now restores the retries used after a model provider error, as the end of a turn already did. When a session's time ends between two retries, the next session counts the ones already used on your chosen model until work restores them.

- The end-of-run self-check now fails for a root `README.md` that is missing or gives no run command, unless the goal's path limit leaves it out in one of the documented forms. Only the goal card this run wrote counts; for a second run on the same branch of one checkout, pass `--base` to the self-check script.

### Fixed

- A clean-checkout test report now resumes in a new session and keeps results from completed commands. Setup runs again, and the interrupted command restarts. If a test command writes to an external system, make it safe to run twice or leave it out.

- The test report now names a full or nearly full disk beside the exit code and test counts of a command that failed on it.

- An unreadable message record no longer blocks other messages or keeps a run from ending. The message status explains what happened, and the finished run names the message as not delivered or possibly not delivered.

- A slow branch download holds up later messages for at most 45 seconds. After about 4 more minutes of waiting, the message goes out without the branch and says so.

- A run now gets one final event even if two steps of its end overlap or one of them fails. A run that ends blocked or cleared while its delivery is being written no longer names a zip or pull request.

- The `Tests` line now lists a failed command first even if another command timed out, and says how many other commands failed.

- A run you cancel is now labelled as stopped by you even if the cancellation triggers a model provider error. The error remains visible in the details.

- The terminal app no longer uses a key typed before a question appears to answer it. A second `q` or Ctrl-C quits only while the quit prompt is still the newest message.

- On slow terminals, screen updates, copied text, notifications, and the bell no longer interfere with each other. You can keep typing during a large copy.

- The end-of-run self-check now prints a note instead of failing for an unchanged root `AGENTS.md` outside the goal's path limit.

## [5.79] - 2026-12-23

### Added

- `ham continue <runId> --review --head <commit>` reviews a later commit in the CodeCommit repository the run delivered to. Use the full 40-character ID at the tip of `harness/<runId>`; it must descend from the delivered head. The report, `ham watch`, `ham pull` and JSON output show the reviewed base and head. A run that delivered only a zip is refused, and an older stage asks for `ham update`.

### Changed

- A goal run no longer stops after five rounds without a file change if those rounds brought new tool output or check results. Repeated commands with a changed short answer, answers seen before, and new lines in the run's records each count for at most five rounds between file changes. `ham watch` says when a run goes on for this reason. If the run stops, its card names the rounds compared and what stayed the same.

- Between two sessions, `ham say --now` is stored as a `--next` message, and `--json` shows that mode.

### Fixed

- Cline's live and final token counts and costs now include sub-agents, counting each model call once. With the goal loop off, calls a sub-agent makes after its prompt was answered are still left out. Totals of earlier runs are not recalculated; where Cline used sub-agents, read them as lower bounds.

- On GPT models with long-context prices, Cline runs that use sub-agents may show a cost range more often, because sub-agent input now counts toward the 272,000-token threshold of a turn.

- When a Cline sub-agent fails but the main agent finishes, the turn is no longer marked as failed and its token counts are kept.

- `ham say` works across a run's sessions, and messages that wait when a session ends go to the next one. A message Cline was taking at that moment is not sent again; its status says so. A run in progress during an update accepts messages again from its next session, but its older worker rejects those still waiting when a session ends.

- A message sent in the last five minutes of a session is no longer refused when another session can follow. `ham say` explains why it cannot deliver a message while a session is only making the test report.

- If the model provider fails during a turn interrupted by `ham say --now`, the message becomes the next prompt in the same session when a retry is left; before, the run ended. The number of retries is unchanged. A message that was sent is no longer sometimes reported as not sent.

- Goal runs in a repository that ignores `.ham/` now stop when they make no progress; before, every round counted as a change.

- If a clean-checkout test report stops early after a command failed, the `Tests` line names the failure first, counts all planned test commands, and says what stopped the report: `ham cancel`, a time limit, the run's deadline, a full disk or a failed install.

## [5.78] - 2026-12-23

### Changed

- For Cline and OpenCode, the built-in default model changes from Claude Sonnet 5.5 to Claude Opus 5.5, or to Claude Opus 5.6 when the run agrees to AWS data review and the stage offers it. Opus costs more per token. A default set on the stage still takes precedence, an older stage keeps its own default, and `ham config set default_model sonnet` keeps Sonnet. `ham doctor` shows the default and its source on a new `default-model` line.

- When `run.allowed_models` leaves out the new default model, a start that names no model is refused, and the message says how to choose one. Add the model to the list or set `default_model`.

- `ham continue` and follow-ups in the terminal app keep the model of the run they continue unless you name another. `ham continue` also keeps its engine. When that run has no recorded model, or the engine you name does not offer it, your settings decide and `ham` says so.

- `ham continue --no-carry` with a target reads the earlier run for its engine and model. Give `--model` and `--engine` as well to start without that read.

- The agreement for Claude Fable 5.2 and Claude Opus 5.6 is now called AWS data review. The setting remains `run.provider_sharing`, and the option remains `--provider-sharing`.

- For a run that agrees to AWS data review, `ham` switches a Bedrock data retention mode of `default` or `inherit` to `aws_review` instead of `provider_data_share`. For models that need the review, AWS keeps prompts and answers inside AWS for up to 30 days and may review them; they are not sent to the model provider.

- Run sessions and the setup and build scripts use pnpm 12.29.0 instead of 12.6.0.

### Fixed

- In the test report, a command line that ends with a literal `exit 0` passes even when an earlier command failed. When an earlier failure decides the result of a line whose last command passed, the command's output names that earlier command.

- `ham say --now` messages sent between turns or while a model call waits to retry interrupt the next turn as it starts instead of waiting for it to end. One sent while the first session is being set up goes out with the first prompt or interrupts that turn.

- `ham cancel` stops a running clean-checkout test report, usually within seconds, or up to about 40 seconds when the report started a local service. Finished commands keep their results, and the others are marked as not run.

## [5.77] - 2026-12-22

### Added

- `opus-5.6` selects Claude Opus 5.6 for Cline and OpenCode. It runs only with provider data sharing on. `opus` still selects Claude Opus 5.5, and the default model is unchanged.

- Under the `Tests` line, `ham pull` and `ham watch` show the last nonblank output lines of each command that exits nonzero or times out. `ham config set ui.failed_output_lines <n>` takes 0 to 16 lines, defaults to 16, and hides the blocks at 0. In `.ham/test-command` or a file supplied with `--test-command`, a line of the exact form `<tool> --version || npm install -g <tool>`, with or without a version, counts as setup without `setup:`.

### Changed

- `ham runs --json` includes an open question as `needsInput`, with `requestId`, `reason`, `title`, `expiresAt` when set, and `askedAt` when it can be read from the request ID. The field stays until the answer or the close is recorded, even past expiry, and is left out when the events cannot be read in time.

- Cline's live token count rises during an engine run, on the next heartbeat after each completed model call. A heartbeat comes every 60 seconds by default, and `AGENTD_LIVE_USAGE=off` turns the live count off.

- `ham watch` shows a run waiting to start as `active (held)`, with what it waits for and what happens next. JSON shows `phase` as `held`, includes `startWhen` and `updateWaitSince` when present, and adds `held` with `words` and `next`.

- `ham watch <runId> --once` prints the next-step sentence of the run detail on its own line after the state. For a stalled or paused run started with uploaded files, the goal-loop card gives `ham continue` with the same `--attach` options instead of `ham resume`. For an unusable profile, `ham doctor` points to `awsProfile` and `region` in `config.toml`.

- The CodeCommit pull request check starts no build unless the source commit has a regular `buildspec.yml` at its root. It tries again after a busy source fetch or a throttled build start; the stage setting `HAMH_PR_CHECK_THROTTLE_WAIT_S` caps the total pause at 0 to 28,800 whole seconds, defaults to 480, and turns retries off at 0.

- The lifecycle pack is 1.34.0. LC-3 and LC-8 judge commit order over the run's own first-parent commits, not commits brought in by a merge. In the eight-step flow, even a request that already decides the design needs a research note or `.ham/context/INDEX.md` committed before the first code commit or with it.

- The lifecycle pack asks scripts to check that `mktemp -d` succeeds before setting a cleanup trap that removes only the quoted temp folder. LC-8 fails a cleanup trap that removes more than the checked folder.

- `--fetch-branch` no longer has a separate count limit. `ham` checks the 6,225,920-byte limit of the start request before sending, and the stage has 900 seconds to stage the branches in turn. A stage of 5.76 or earlier still takes at most eight.

- When the harness stops a goal loop, the goal-loop card and the final card in `ham pull` and `ham watch` show how many files differ from the starting code, including lifecycle records, if any differ. A stop for no progress within a round describes the idle stretch, not the whole run.

### Fixed

- Setup and update take the image that builds Cline from Amazon ECR Public instead of Docker Hub, so a Docker Hub rate limit no longer stops them. `CLINE_FORK_IMAGE_MIRROR` names another registry, and a failed pull is tried again.

- When the root volume refuses a write of a saved copy because it is full, over quota, read-only, or returning an I/O error, the harness makes the copy again on the checkout's storage. It keeps later copies there for the rest of the session. When the worker's own test write on that volume also fails, the run ends with the work it has and asks no question.

- AWS errors in reasons, in answers of the service and in command output show the short message rather than the SDK debug text. Replies without a modeled error code include the HTTP status when available, and the full text stays in the log.

- The clean-checkout report marks a command that cannot start as `NOT RUN` with its cause, without counting it as passed or failed. `EVIDENCE.md` says that a guessed whole-workspace `cargo test` would test the whole workspace but was not started.

- A rules check names the cause when its file listing program cannot start.

- A review round needs a closing message after its last tool call to count as finished. If it fails without that message and changes no files, or the harness cannot tell whether files changed, the run keeps the report from before the review.

- When the worker's disk refuses the clean-checkout test report, the harness stores the whole report from memory. If the whole report still cannot be saved, the harness saves it without command output, keeping exit codes, counts and limits. The run says why the output or the report is missing, and says the report is saved only after storage accepts it.

## [5.76] - 2026-12-21

### Added

- `latest` (any letter case) is a reserved model name that `--model`, `HAMH_MODEL` and `default_model` take, not a row in the model list. At each start, `ham` resolves it to the default model of the run's engine and names the concrete model id in the request. A typed `--model latest` beats `HAMH_MODEL` and `default_model` in the shell and the terminal app; `run.allowed_models` and `ham say --model` do not take `latest`.

- `ham review <runId>` starts a group of reviews for a delivered run, one lane per `## <name>` section of the built-in four-question spec or of `--spec FILE`, where a `## skeptic` section replaces the skeptics' question instead. Repeating the command starts a skeptic for each delivered review that has no skeptic yet. The terminal app's `/review <runId>` shows a preview first, and a second Enter runs `ham review`. `ham review <runId> --findings` starts nothing, lists findings with quotation checks and verdicts, and exits 1 with `INCOMPLETE` and the reasons if the group is incomplete; `ham review` takes `--json` with and without `--findings`.

- The tag explorer on Runs (`t`) filters by all picked tags by default; `o` switches between all and any, `x` excludes a tag, and Enter applies the query to Runs. `s` cycles the other tags through run count, newest run and name, and `h` hides or shows tags used once without hiding picks or exclusions.

- The tag explorer matches tag synonyms only on a stage that stores them, reading them through `GET /v1/tags/synonyms` when it opens and on `r`. No stage stores synonyms yet, so for now the find line matches tag text. `tags.meaning_search` is on by default; `ham config set tags.meaning_search off` keeps text-only search.

- Every worker image family includes `lsof` and the `openssl` command.

- The tool layer offers `web_search`, `web_fetch`, `repo_download` and `job_wait` alongside `code_search` when research is on for the run. The web tools use the same research service as `ham-research`; fetched pages and repositories go into the run's context folder. `research.enabled = false` leaves out the web tools, the worker setting `AGENTD_TOOLS_DISABLE` leaves out single tools by name, and the stage setting `HAMH_TOOLS_MODE` turns the whole layer on or off (off by default).

- `--test-command <file>` keeps the file byte for byte as `test-command` outside the work tree in each session; `HAMH_TEST_COMMAND_FILE` names it and `.ham/test-command` stays unchanged. The session prompts name the file so the engine can run the same commands as the report; `AGENTD_DIRECT_TEST_COMMAND_LINE=off` turns off those notices but keeps the file and variable.

- With the clean-checkout test report on, a session with a base commit starts a low-priority test run on a clean checkout of that commit while the engine works. A repository whose Compose file declares a database or a broker gets no base run. The first prompt names `base-tests/report.md` under `HAMH_ENGINE_CONFIG_ROOT`, where the engine can see which tests already fail; the base results do not change delivery or the report on the delivered head. `AGENTD_BASE_TESTS=off` turns off only the base leg, and `ham config set report_tests off` turns off both.

### Changed

- The New run screen opens on the prompt by default, with a line naming the engine, model and target. Tab shows the full form without changing your text or settings; `ham config set ui.new_run_layout form` opens on the form next time, and `prompt` restores the default.

- The default rules from `ham rules init` ask the engine to use `ham__code_search` or `ham_code_search` for file contents when listed. They ask it to use `rg` otherwise, for multiline patterns, for files over 2 MiB, or when the tool cuts its results short and more matches are needed.

- On a disk with room, before the engine starts, the session checks only the checksums of a kept pack, its index and its reverse index if present, without running Git or limiting pack size. A failed check removes the pack and logs why; a check that takes more than 60 seconds is given up, and no pack is written again in that private repository.

- Failover uses equal jitter: retry and outage pauses are random waits between half and all of their scheduled length, with a 5-second floor for outage waits and a provider retry-after floor capped at 120 seconds for retries. After a transient failure, a route the engine already tried at least twice gets no resume by default while another usable route remains. `AGENTD_DIRECT_SPENT_RETRIES` can allow resumes up to the route's usual budget; without another usable route, that budget is unchanged.

- A stopped goal loop sends the open numbered checks from the goal card on its first continue after an aborted round, when the card has checks, and that continue does not count toward the limit. After `AGENTD_GOAL_KICKS_MAX` continues without a file change (0 to 5, default 2), the loop sends the numbered checks or repeats the goal instead of ending the run; 0 sends them at the first stop. The run's events name the cause of each aborted round when known.

- The package proxy log adds the requested path after the package prefix to the 404 line of every routed package request, for example npm, PyPI or Go: `agentd: pkgproxy <kind> 404 <bytes> <ms> <path>`. The path does not include a query.

- The lifecycle pack is 1.33.0. `lifecycle-research` asks for 2 or 3 comparable projects in an empty or harness-only checkout when research is on, a check of what would make the chosen option wrong, and a small runtime probe when the decision depends on behavior the session can safely test. `lifecycle-loop` keeps the supplied goal order; otherwise it puts the failing reproduction first for a fix or the thinnest working path first for a new build with several parts.

- In the lifecycle self-check, LC-7 notes a missing root `README.md` or one that gives no run command rather than failing on it when a goal check limits changed paths, leaves the file out, and the run leaves it untouched. LC-4 does not count deleted fixture data or a test file moved under the same name as a deleted test.

- Forward event reads stop at a gap in a shard's sequence numbers. For workers that handle the refusal, an event batch with a new event at or below the shard's stored tail and no already stored event gets HTTP 409 `event-behind-shard`; the worker assigns new event IDs and retries, and questions remain answerable.

- While every try at a repeatable command-line call fails to resolve the stage address, the call keeps trying for up to `api_endpoint_lookup_wait_seconds` seconds counted from the first try, with no fewer than its usual tries. The setting ranges from 0 seconds to one hour, default 120 seconds. Setting it to 0 keeps the usual five tries, as does the terminal app regardless of the setting. The final error gives the lookup count and the elapsed time after repeated lookup failures.

- The end commit leaves out untracked files that match the root `.hamignore` at the run's base, using `.gitignore` syntax; tracked or staged files and the run's records stay. The files left out stay in the saved end copy, and the run card names the first file and the count. A session without saved copies leaves nothing out, and if the end copy cannot be saved the harness tries to commit the files after all.

- When no test command is named for a workspace with two or more members, the test report adds a whole-workspace `cargo test` and marks it `NOT RUN` by default, without starting it or counting it as a failure. Explicit commands in `.ham/test-command` or `--test-command <file>` still run; `AGENTD_REPORT_GUESS_WORKSPACE=on` restores the guess.

- When the goal loop quotes your messages, it asks for one line per message in the engine's final reply. At the end, the run screen names messages with no answer line and messages the engine says it did not act on, without changing the outcome; a line before the review round counts if the final reply has none for that message. `AGENTD_GOAL_MESSAGE_ANSWERS=off` turns off the request and notices, and a cancel or session deadline produces no such notices.

- In `auto` mode (the default), `scripts/node.sh` runs `node`, `npm`, `npx` and `pnpm` on the machine when its Node and `pnpm` versions match `host_node` and `pnpm` in `tools.lock`, and in the container otherwise. `NODE_SH_MODE` also takes `container` to always use the container or `direct` to use the machine and exit 1 when the versions differ; `cdk` always runs in the container.

### Fixed

- A blocked reason shows each AgentCore error message once without the SDK debug text, which stays in the log. Replies without an error code, and unrecognized throttle or server error replies, include the HTTP status, such as `(HTTP 429)`.

- If every start of a run fails before its session is invoked and the run then reaches its time or session limit, the run ends blocked with `stopped_setup_failed` and says the engine did not start, rather than reporting a lost session. The reason names the limit reached and why the last start did not run.

- `--attach` accepts a zero-byte file and places it as an empty file, which `INDEX.md` marks as empty. If an older stage refuses it, `ham` reports `empty-attachments-needs-update` and does not retry without the file.

## [5.75] - 2026-12-19

### Added

- `ham say <runId> '<text>' --fetch-branch <branch>` brings a branch of the run's repository into a working session as `origin/<branch>` before the text. The stage refuses a branch the repository lacks. A `--now` message waits for the end of the current turn while its branch is staged, and if the session cannot fetch the branch the text still goes out with the reason. `ham say --status`, `ham watch` and the terminal app's messages view show whether the branch was staged; `--json` reports `fetchStage` with the state `pending`, `ready` or `failed`.

- `--check-wait <minutes>` or `run.check_wait_minutes` makes a run that is about to deliver save the head it would deliver and wait once for a check result on that head. `ham say <runId> '<text>' --check-result <file>` sends the result: a pass lets the run deliver, while a fail sends the coding agent back to work and the run waits again on its new head. If no result arrives in time, the run delivers without one. The delivery card's `Check` row and `check` in `summary.json` show the result for the delivered head. A run that holds for no check also takes a result: a fail goes to the coding agent as feedback, and the card shows no `Check` row.

- `ham watch --session <name> --until <kind>[,<kind>...]` waits for the oldest unacknowledged transition of a named kind or a blocker. It exits 0 for a named kind and 3 for a blocker you did not name. The new kind `artifact_ready` means the head a run is about to deliver is stored, while the run's own checks still decide how it ends, and `no_progress` means the run's session recorded no event for `--no-progress-after <minutes>` or `run.watch_no_progress_after_minutes`.

- `ham risk record <runId> accept|override|revert` stores a decision beside a run's advisory risk report. `override` and `revert` require `--reason`, and `--hotfix-run` names a later run of yours that fixed the change; `ham watch <runId> --once` lists the decisions. `ham risk calibration` counts runs by their newest decision and shows the gate set by `risk.gate_min_cases` and `risk.gate_min_agreement_percent` without enforcing it.

- `--context <n|max>`, or `--context <model>=<n|max>` with the run's model, sets the context window for one run on the start line, in `ham continue` or in the New run screen's Options box. ham refuses a number above the model's window before it sends anything, and a run on an engine without a context window setting refuses the option.

- `harness_tools.enabled = false` in `engines/cline.toml`, `ham engine cline set harness_tools.enabled false` or the Settings screen's Harness tools row turns off the stage's tool server for your runs. The key accepts only `false`; only the stage can turn the server on.

- `run.dox` (`off`, `on`, the default, or `hard`) selects the DOX starter that `ham rules init` installs and appears as `DOX starter` in Settings. `hard` adds a `## Verification` section and `dox_lint.py`, and the run's self-check prints a `DOX-LINT` line. After a switch away from `hard`, `ham rules init` removes the lint if you have not edited it. `ham lifecycle init` copies the lint only with `hard`.

- `run.command_window_minutes` sets how far back the goal loop looks for a running command's CPU use, which keeps its stall rule from counting tool calls. The range is 0 to 1,440 minutes; 0 judges each sample on its own.

- While a run works, its tokens so far reach the stage once a minute by default, from the session's first usage figure on; the stage setting `AGENTD_LIVE_USAGE=off` turns this off. `ham costs` includes those tokens and marks the row `(active)`, and `ham runs --json` includes `usage` for active runs.

- `ham link --json` includes `credentialExpiresAt` when the stage provides the expiration time of the signing credentials. The link expires before its 15 minutes if those credentials expire first.

- `summary.json` and `evidence/direct.json` list each placed attachment's name and size under `placedAttachments`.

- The stage setting `HAMH_RUNTIME_SIZE` (`1024`, `2048`, `4096`, `8192` or `none`) sizes the microVM sessions of a `V2` stage, up to 8 vCPU and 32 GB of memory at peak; a size on `V1` is refused. Setup keeps the setting, and `HAMH_RUNTIME_SIZE=none ./setup.sh --update` restores the default 2 vCPU session.

- `scripts/deploy-preflight.sh` checks that the Region of the selected account entry is one a stage deploys in, `us-east-1` or `us-west-2`. With `--profile <profile>`, it makes its AWS reads with your own AWS CLI profile.

- `ham pull <reviewRunId> --artifact findings` names the commit the review run started on in its first line, or as `startedOnSha` with `--json`, and exits 1 if that commit is unknown. The review run's instructions ask for the commit `git rev-parse HEAD` printed on the first line of `review/FINDINGS.md`.

- `ham watch --json` and `ham pull --json` include `outsidePrompts` exactly when the delivery card shows its `Outside` row.

- The run card names the first file held back under `.ham/held-back/`, counts all held-back files and says whether they are in the branch or the zip.

### Changed

- `ham continue` carries over the earlier run's `--read` repositories, compute choice and `--container-signals` when its stage recorded them, unless you supply replacements; `--no-carry` and `--review` carry none of them over, and an earlier `auto` compute choice leaves the choice to your settings. It lists the `--attach` files it does not send again on standard error, and the same `--attach` sends them. The terminal app's follow-up box keeps the same inputs and says what it carries over in its confirmation panel.

- When `harness/<old run id>` still holds the delivered commit and that work is not merged, a follow-up of a run on a CodeCommit repository opens its pull request into the earlier pull request's destination, usually `main`. It lists the whole line of work, and the earlier pull request, if it is still open, is closed after its link comment, so a line of work started on this release keeps one open pull request.

- No count of lost sessions ends a run: it starts a new session after each lost session while time remains, up to its session limit. A session start that did not run, or a failed restore, pauses for 30 seconds before the next start, with the pause doubling up to 15 minutes; the Runs screen shows `session paused`, and `ham cancel` ends the pause at once. A start the stage refuses before the session runs ends the run at once with the refusal's words.

- If a session has too little time for the clean-checkout test report but the run has time for another session, the run starts a report-only session and delivers after it finishes.

- While CodeCommit throttles a run's repository read or Lambda throttles its planning call, the run waits in planning and tries again instead of ending blocked. `ham runs --json` shows `throttled: ...; the next try is at <time>` as its status reason, and the run ends blocked only at its deadline or when its history has no room for another try.

- A `ham say` message that the coding agent takes between rounds of its goal loop counts as read only when the round that carried it finishes its work; otherwise the service sends it again. If the message may be unread, the notice says whether the run ended, time ran out or no message turns remained.

- OpenCode runs read the root `AGENTS.md` of their work tree, such as the DOX starter, from their first request.

- The stop sentence of a run stopped for no progress and the brake card of a stalled or paused run name `ham resume <runId>`, and `ham continue <runId>` with the same `--attach` for a run started with uploaded files. A complete run shows no resume advice.

- The lifecycle pack is 1.32.0. Its self-check does not ask for build or test commands from a root `AGENTS.md` that you wrote and the run leaves unchanged.

- When a run stops because of its session disk, its question lists the folders that hold the space, largest first with their MiB: the checkout, the coding agent's npm cache and temporary folder, and `/tmp`.

- The stage settings `AGENTD_DIRECT_COPY_LATE_MS`, `AGENTD_DIRECT_COPY_GIT_LIMIT_MS`, `AGENTD_DIRECT_COPY_STORE_LIMIT_MS` and `AGENTD_DIRECT_STOP_COPY_BUDGET_MS` set the work-copy limits, clamped to 100 ms to 86,400,000 ms; 0 keeps the default. The defaults are unchanged.

- When the stage's release label names the source tree of the stage's record and its version is the clone's `VERSION`, the plan of a `--force-deploy` of the record's commit names that commit in a `commit:` line and shows `label: the backend reports vA and keeps it after the deploy`.

### Fixed

- `--check` on the start line names a missing `--base` branch under the rule `base-ref` and exits 1, unless the base is the branch `harness/<runId>` of an `--after` run on the same repository.

- When the stage would refuse a start's compute, `--check` with `--compute instances` on the start line gives that refusal, such as `compute-unavailable` when the stage has no Instances worker runtime, and exits 1.

- Delivery retries `git fetch`, `git ls-remote` and `git push` after CodeCommit returns HTTP 429, 500, 502, 503 or 504, with random pauses and no try later than 600 seconds after the operation began; a throttled CreatePullRequest call pauses within `HAMH_DELIVERY_THROTTLE_WAIT_S` (480 seconds by default). If the push or the pull request still fails, the run stays complete and keeps its zip and label. `ham watch` and `ham runs` report the problem, and `--json` includes `deliveryProblem`.

- Run sessions read most of the stage's values from settings the deploy writes, so many starts at once make fewer Parameter Store reads. Setup retries a throttled read of its outputs for up to 900 seconds, and a client-only update whose reads stay throttled stops with `reason=throttled wait=yes` and names those reads.

- If a session sends no end record because its disk refuses writes, the run says that the disk refused writes.

- A session whose root volume refuses its files at the end still saves its summary and its final bundle, so the run keeps its label and disk-stop notice.

- When a session is asked to end, the run says the work is kept only when a copy that began at or after the request was stored, or nothing had changed since the last copy.

- If files read back from a stopped session were written over after their check, the run delivers another copy in their place when one exists and says which: the last saved copy or files read back from an earlier session. `ham pull <runId> --snapshot` downloads the last saved copy.

- The first prompt of a later session no longer states a stop word, attempts or tool calls it was not given. It also says how many changed files its list leaves out.

## [5.74] - 2026-12-16

### Changed

- The `lifecycle-adr` skill keeps the exact heading of its section on the decision records it consulted, whatever the request or the repository calls those records, and repeats the section in every message that ends a prompt, including the reply to the review of the delivery. The section goes before the closing lines, so a `BLOCKED:` line stays last. `Missing knowledge:` lines are statements without question marks.

- The section "The delivered copy" in `EVIDENCE.md` ends with what a saved copy leaves out: untracked files under `node_modules/`, the top-level `build/` folder and `target/` (see `run.exclude_target_dir`). It also gives the count of differing files in those folders when any differ.

- When the model provider's content filter stops a run and no other model remains to take it, the Detail line shows `ham continue <runId> --model <alias> '<prompt>'` to continue from the run's code on another model. It also points to `ham models` for the aliases.

### Fixed

- Codex runs no longer stop at the first check when the model ID starts with `aws-mantle/`.

- A run whose first session the stage refuses at its check of the session request now ends after that one start, with the refused field in the reason, instead of being retried as a lost session.

- Restoring a saved copy checks that every file in the commit is present and complete before the restored tree is used, also when no start bundle is needed. A partial file caused by a full disk or a file-size limit fails the check even when `git` exits with 0. When the check fails, the destination stays unchanged, and the error names the first incomplete or missing file when it finds one.

- When CodeCommit `GetRepository` fails in a way that may pass on a retry, for example a throttle, a server error (5xx) or no answer, the repository read gets up to 8 tries within 30 seconds, with random pauses whose upper limit grows from 0.2 to 5 seconds. A read that still fails after its tries blocks the run at planning, with a reason that starts with `unavailable: CodeCommit GetRepository:`.

- The clean-checkout test report adds the counts of separate `unittest discover` commands when they discover different folders and neither folder contains the other. Before, it used only the largest count.

- With several backends, for a backend that `ham doctor` cannot sign in to or reach, or whose checks run out of time, each `git-host` or `provider-data-sharing` line it could not check shows `WARN` with the cause instead of `PASS`: `git-host` says `not checked` and `provider-data-sharing` says the Bedrock data retention mode was not read. A line checked before the time ran out keeps its result. The exit codes are unchanged.

## [5.73] - 2026-12-16

### Added

- Shift-Enter inserts a newline and Alt-Enter sends the input in the TUI on terminals that support keyboard enhancement flags. `ui.keyboard_enhancement` is on by default; turn it off to stop `ham` from requesting the flags. `ham` restores the terminal's flags on every exit it handles.

- `scripts/deploy-preflight.sh` now checks the Admin role, the CDK bootstrap version, Docker, and whether Bedrock lists the stage's default model. It also checks the other engine's model when the stage entry sets one.

### Changed

- `EVIDENCE.md` and the pull request description now list each delivered `package-lock.json`, `yarn.lock`, `uv.lock` or `pnpm-lock.yaml` that contains a loopback URL, which an install on another machine cannot reach. The user guide gives the commands to regenerate such a file, including for Yarn 2 and later.

- If the first tagging answer leaves a run without an accepted tag, the service asks the tagging model once more with a reminder.

- The setup runner, the Cline fork build and `tools.lock` now try a tool download again when it fails or does not match its checksum. `HAMH_RETRY_ATTEMPTS` sets the number of tries (default `4`) and `HAMH_RETRY_PAUSES` the pauses (default `5 15 45`). A file that does not match its checksum is never used.

- `disk-guard --clean` now also removes old entries of the shared temp folder that belong to the user running it and that no process holds. `DISK_GUARD_SHARED_TMP`, `DISK_GUARD_TMP_AGE_HOURS` and `DISK_GUARD_TMP_BATCH` set the folder, the age and the batch size. A bad setting fails only that step.

- A change inside a crate's own `tests/` folder no longer changes the worker image key, so a change to tests alone needs no new worker image.

### Fixed

- A run that the goal loop stops for lack of progress now ends `stalled` even if it changed files, and `ham resume` continues it. A round that `ham say --now` ended does not count toward that stop.

- A run now recognizes a full context window from the provider's own stop reason in the error data as well as from the error text, so either one gives the run its one automatic fresh session.

## [5.72] - 2026-12-15

### Added

- `ham watch --once --json` adds the watched run's list fields: `lastActivity`, `createdAt`, `session`, `name`, `nameSource`, `tags`, `baseRef` and `target`, as in `ham runs --json`. The lookup asks only for runs with that run ID created at or after the watched run. If the lookup fails, the line omits `lastActivity`, `name`, `nameSource` and `tags` and takes the other fields from the run itself. The exit code stays the same.

- `ham watch [<runId>] --events [--tail <n>]` reads the run once and prints its recorded progress events, oldest first. The events include your prompt, the tails of the engine's messages, one row per tool call and the run's notices. It then prints exactly what `--once` prints and returns the exit code for the run's state, without following the run or downloading anything. With `--json`, each event is one line, `{"event": {...}}`. `--tail <n>` keeps only the newest n events. `--events` is refused beside `--session` and in the terminal app.

- For a run that has ended and delivered, `ham watch --once --json` adds `finalMessage`. It has the engine's final message in `text` (at most the first 6,000 characters, without terminal controls), the full message length in `chars`, and `cut`, which is `true` when `text` is only the start of the message. The member is `null` if the run left no message. The last line of a followed `ham watch <runId> --json` carries the same member. If the message cannot be read, the member is omitted, standard error says so and the exit code stays the same. In `ham runs --json`, a delivered row adds `finalMessageFrom` with the command that reads the message, without an extra request.

- The service reports how each session ended unless it was lost. `ham watch` prints a line when a session reaches the session time limit and hands over, and the run screen's conversation shows the same line. For a run with more than one session, the run card has an `Ended` row for each of the newest three hand-overs. Once a session has ended, `ham watch --json` adds `sessionList` with one object per session. Each object has `session`, `startedAt`, `endedAt` and `reason` (`time-limit`, `engine-stop`, `run-time`, `no-progress`, `cancel`, `restore-failed`, `session-lost` or `lost`).

- When a run's summary records a switch of route, model or reasoning effort, `ham runs --json` shows `endedOnModelId` for the final model ID and `modelSwitches` for the switch count. `model` still shows the starting model. In `ham watch --json` and `--once --json`, the `run` object adds `modelSwitches` with `modelInUseId` while the run is ongoing or `endedOnModelId` after it ends. When a restarted engine loads its saved conversation on another route, that counts as one switch, and the notice says why the run is on that route. Runs with no switch omit the added fields.

- With `--json`, an error that ends a command with exit code 1 or 2 also prints one JSON object as the last line of standard output: `{"error":{"code":...,"message":...,"httpStatus":...}}`. The `code` is the stage's own code for a refusal, `usage` for a usage error or `stage-predates-route` if the stage is older than the command. If no stage answers, the code is `error` and `httpStatus` is absent. The standard error line and exit codes are the same as without `--json`. Local file commands, `ham pull --artifact findings`, `ham emptied`, `ham doctor`, `ham update`, `ham watch --session` and the terminal app do not print this object.

- `--base <branch>@<commit>` pins the run's start to a full 40-character commit; `ham` refuses a short commit before sending anything. The stage compares the commit with the branch tip when the run starts, before it writes the run's copy of the repository or starts a session; a held run is checked when its session starts. A different tip blocks the run with a reason naming the branch, repository, tip and required commit. The pin works only with `--repo cc:<name>` and is refused with `--s3-only`, `--new-repo` or `--every`. `--json` start lines and `ham runs --json` name `requiredBaseSha`. If the stage is too old for the pin, `ham` says so, points to `ham update` and starts nothing.

- The start request has the optional member `requiredBaseSha`, the commit a run must start from. The protocol version is 1.89.0.

- The client setting `engine.preview` lists engines to try before they are generally available and today takes only `codex` (`ham config set engine.preview codex`); any other word is refused. With the setting, `--engine codex`, `default_engine = "codex"`, `/engine codex` and the Engine box on the New run screen select Codex. The terminal app's message box reads a typed start line and a typed `ham continue <runId> ... --engine codex` as the shell does, and `/engines` lists Codex as `preview`. Changes to `engine.preview` or `default_engine` on the Settings screen take effect in the Engine box, `/engine` and the New run screen without a restart. Each Codex start sends a model from Codex's own list and prints a line on standard error that Codex is a preview engine that has not passed this release's gate. Without `--model`, if `default_model` or `HAMH_MODEL` names a model Codex does not list, a start in the shell, `ham continue` and the start check `--check` use Codex's default row and print a line that names both models. A follow-up from the terminal app uses the same default row without showing that line. The New run screen always sends the model its Model box shows. A `--model` Codex does not list is refused. `ham models` and `ham models --server` both list the Codex rows with the note `preview`, and `ham config unset engine.preview` is refused while `default_engine` names Codex. The stage still decides whether to run Codex; without the setting, choosing Codex still starts nothing, and the message now names the setting.

### Changed

- After one resume from silence, a second silence restarts Cline on the same files if the run still has its one automatic fresh session. Cline uses its saved conversation when it can load it. A silence after that asks you. Before, a second silence asked at once. There is no new setting.

- A start with `--read` repositories that the stage does not admit is refused before a run is made. One refusal lists refused repositories after the target's own reason (`blocked: refused for --read: <reason> | <reason> | ...`) and is limited to 1,000 characters. If the full list would exceed the limit, the refusal keeps the full sentences for the first repositories that fit and ends with `and N more`, where N is the number omitted. The first repository is always named. The command exits with code 12 and no run ID. The message for one refused read is unchanged. `--check` lists every reason for each refused read. Before, the start was accepted and then blocked in planning with only the first repository named.

- With `--allow-active-runs`, an update that may change the worker runtime checks each active run before taking the deploy lock, installing the runner or building anything. This also happens in `--dry-run`. A run the stage can serve gets an `ok` line; if any run cannot be served, the update exits with code 7, names each such run with its version and the reason, and changes nothing. A run whose first session started before the stage recorded worker protocols keeps working through the update if the stage has a record of its worker. The deploy prints where it learned the protocol and records it for the version. Before, the build refused such an update and refused a run whose first session started before the stage recorded its worker protocol.

### Fixed

- If no clean-checkout test report was made for a run, the pull request description ends with "...; no clean-checkout test report was made, and a comment below says why." The comment gives only the reason. `EVIDENCE.md` keeps the line about the test commands only for a report that ran or timed out. Before, the description said the zip carried a report and a comment gave its result, and both the comment and `EVIDENCE.md` said what the test commands did.

- The clean-checkout test report no longer runs a lifecycle log or goal card command with text inside `$( )` or backquotes, or with a placeholder in angle brackets such as `<goal check 2 files>`. It lists the command as `NOT RUN` ("could not run as written") and moves on to the next command. A redirect such as `< /dev/null` is not a placeholder. Lines from `.ham/test-command` and `--test-command` run as before.

- `./setup.sh --update` now recovers a runtimes stack in `UPDATE_ROLLBACK_FAILED` after taking the stage's deploy lock and looking for active runs. It reads the stack status again and needs no recovery if the stack now reads `UPDATE_ROLLBACK_COMPLETE`. While waiting, it writes the deploy lock again so the stage keeps refusing new runs. It skips a `live` endpoint only if, right before the call, the endpoint answers READY on the version the rollback sets on it. The plan, `--dry-run` and `--preflight-only` say what "would be rolled back" and change nothing. The plan names any `live` endpoint it cannot read in a warning and says it would be rolled back, not skipped. If you press Ctrl-C during recovery, the message says that the call may have reached CloudFormation, that the stack may still be rolling back, or that it was rolled back. Before, recovery ran right after you answered yes, before anything else, and used the stack's version output to decide whether to skip the endpoint.

- For a run that keeps one worker version and has no record of its own worker image, the service uses the image recorded for that version to decide whether `ham say <runId> '<text>' --model <id>` can switch models. If that image predates model switches, the service refuses the message with HTTP 409 `no-model-switch` and stores nothing. Before, the service took the message and the older worker set the switch aside.

- The reader of the engine's earlier messages ends the current message at a skipped record after a gap in record numbers. Two earlier messages no longer appear as one in EVIDENCE.md.

## [5.71] - 2026-12-14

### Added

- The Environment section of `ham --help` lists `HAMH_IDEMPOTENCY_NONCE`, which you can set to a value of 1 to 64 visible ASCII characters. If every try of a start ends with HTTP 429 or 5xx, a dropped connection or a timeout, `ham` prints the value the start used after the failure line and tells you to resend the same start with it set. If the model and engine came from `HAMH_MODEL`, the stage's list or a default rather than the start command or `config.toml`, the printed line also gives `--model <id> --engine <name>` to add so another `ham` uses the same model and engine. Resending with that value returns the run if the stage made one and starts no second one. A start with `--every` without `--start-at` or with `--ref` is a new request each time, so `ham` points to `ham runs` instead of printing a value. Standard output and the exit code are unchanged.

- In the zip, `EVIDENCE.md` quotes the engine's earlier messages after its last message, oldest first, so references to them can be checked in the zip. The messages come from the run's stored conversation when delivery is planned, and `evidence/direct.json` keeps them as `earlierMessages`. The section leaves out the last message and the message before the review round, and keeps the newest messages that fit in 200,000 characters total. If older messages do not fit or part of the conversation cannot be read, one line says so and points to the whole conversation in `ham watch <runId>`. With no stored conversation, the record and `EVIDENCE.md` are unchanged.

### Changed

- A goal-loop run with `--input-wait` above 0 asks you to choose when Cline ends two rounds in a row with the same `BLOCKED:` line naming options, even after file changes. The line can name a decision record for the run, two labels such as `option A` and `option B`, or a choice with `either` and `or`. The question says `decision`, its card is titled "Cline asks you to choose", and `ham decisions` lists the record while the run waits; its reason code stays `no_changes`. An answer sent with `ham say` reaches Cline in the same session and the loop goes on. The run ends as before when a `BLOCKED:` line has no options, there is no answer window, you finish the run or nobody answers in time.

- In `ham watch --json`, `memoryNoticesDropped` counts the notices represented by dropped run-view entries instead of counting the entries themselves. Each folded entry adds its own notice count. In line mode, `ham watch` prints once per watch: "The run view keeps only the newest memory notices of this run; older ones are no longer in it."

- When the memory guard cannot read the engine's memory, it uses every reading it has to name the holder using the most memory and ends nothing. If that holder is a group of processes that earlier commands left to process 1, the notice says: "Processes that earlier commands left to process 1 hold the most, but the memory of Cline could not be read at this look, so the harness ended nothing." The guard ends such a group only at a check that reads the engine's memory.

### Fixed

- Memory notices that report nothing was ended now fold into one run-view entry when their holder and conclusion sentence match. This applies to every holder, including shared memory (`Shmem`). Previously, changing MiB figures for memory-backed folders kept shared memory notices in separate entries.

- When the review round fails after changing files, the run ends with the round's own outcome, such as "Cline stopped: it ended its turn without a message", not "Cline reported done". `EVIDENCE.md` says Cline's last report predates the round and does not describe the delivered head, and the pull request description quotes it under "Cline's message before the review round". Before, the failed round put the work turn back, so the run read "Cline reported done" for a tree no report described. If the failed round changed no files or the harness could not tell whether it did, the run still keeps the previous turn's outcome.

- Lifecycle pack 1.30.0 limits the self-check's `LC-2` to the context-index rows the run added or changed. Problems in rows from earlier runs go into one note that never fails the check. A header line that matches the first header is skipped wherever it appears, and a different header is a problem of its own. Before, a run that built on earlier records could fail `LC-2` on an inherited row until someone edited it. `ham rules init` replaces an unedited copy of the earlier check texts and keeps an edited one.

## [5.70] - 2026-12-14

### Changed

- Below the memory floor, the memory guard can now end the largest process group that an earlier command left behind for the engine's user, if it holds the most memory and every process carries the run's marks. The notice gives the program, PID and MiB, and the next prompt tells the engine once. When `Shmem` leads, only a command using more memory than the engine qualifies, and its notice names the memory-backed folders with their MiB. Crossing notices also give the memory of the machine, the engine, its largest command, the worker and the left-behind processes, plus `Shmem` and `AnonPages`.
- Memory notices that end nothing fold into one entry per holder and conclusion. The entry tracks `count`, `lastAt` and `lowestMib`, which line mode gives in one sentence. The run view keeps the newest 32 entries. `memoryNoticesDropped` counts older entries dropped, and line mode reports that count once.
- Besides `target/`, the local exclude list now holds `node_modules/` at any depth and the top-level `build` folder if the start commit has no files there, regardless of `run.exclude_target_dir`. End commits and saved copies leave the untracked files of these folders out and keep tracked files. Use `!node_modules/` or `!/build/` in `.gitignore` to keep a folder. Reinstall packages after `ham pull <runId> --snapshot`.
- Lifecycle pack 1.29.0 gives seven rules for proving work across its three texts. Tests a run adds must pass without `.ham` records or Git history and keep golden values in committed files. The base-commit worktree serves only the run's own claim. `ham rules init` replaces an unedited copy of the earlier texts and keeps an edited one.

### Removed

- Each `memoryNotices` entry in `ham watch --json` drops `text`. It keeps `at` and carries the notice sentences once in `lines`.

### Fixed

- A follow-up (`ham continue`) of a run that was delivered as one flattened commit now pushes its own `harness/<run>` branch and opens a pull request. Before, the delivery answered unavailable and pushed no branch.
- When the session's root volume has no room, the run asks nothing and ends at once with the work so far. The notice names the engine and points to `ham continue <runId>` to go on in a new session on a fresh disk. Before, the run asked a question that no session could take and waited until it expired.
- The clean-checkout test report leaves more disk room for a JavaScript package. Before its first command it removes the npm cache left in the engine's home, and its commands use a separate npm cache that is emptied after each command. A command that runs out of disk gets a `DISK:` line after `NOT RUN` with free space and the run's folder sizes.
- For runs with multiple sessions, the pull request's run line and `EVIDENCE.md` show the time from the first session's start to delivery planning as `Wall time <h m s> over <n> sessions (last session <h m s>).` Both previously showed only the last session's time.
- `ham say` previously refused messages during the review round. `--next` now becomes Cline's next prompt after the round's turn, and `--now` waits until the round finishes. If the round fails, a notice names the undelivered message. The final refusal now reads "the run is ending and takes no more messages; its work is delivered when the run ends, and a follow-up run can start from that result then".
- When the backend's overall report time stops a command, the suggested `run.report_command_minutes` now uses that overall time. Following the advice extends the budget on backends with a step limit above the default. The old calculation used the 300-second default step and left the budget unchanged when the backend's step limit exceeded 600 seconds.

## [5.69] - 2026-12-14

### Added

- A run can set its own silence limit with `run.silence_minutes` or `--silence-minutes <minutes>`. The harness cancels the prompt after that long without engine output. It then resumes once. Both forms take whole minutes from 1 to 60. The option wins over the key. With neither set, the backend's value applies. That value is 900 seconds unless `HAMH_PROVIDER_SILENCE_S` is set on the backend. The engine's limit for one silent model request is 120 seconds less than the run's silence limit. With `--silence-minutes 60`, the engine gets 3,480 seconds. `ham continue` and the `Options` box on the New run screen take the same option. The limit needs no goal loop. A change to `run.silence_minutes` applies from the next run.
- A backend that predates the per-run silence limit refuses a start that sets it. `ham` names the setting and tells you to run `ham config unset run.silence_minutes`, drop `--silence-minutes` or update the backend. `ham` does not resend the request with the limit omitted.
- The start request has the optional member `providerSilenceS`. It is available in protocol 1.88.0 or later. It takes whole seconds from 60 to 3,600. The backend returns `400` with `bad-request` for a value outside that range. `ham` sends it in seconds from `--silence-minutes`, or from `run.silence_minutes` if only the key is set. With neither set, the request is byte for byte the same as an older client's request. Without the member, the backend's value applies. With the member, the run's limit wins over the backend's value in every session of the run. The protocol version is 1.88.0.

### Changed

- When the repository names no test command, the report can choose `cargo test` from `Cargo.toml`. A build still in progress at its own limit is listed as `NOT RUN`. That line now ends with ``Raise the limit with `ham config set run.report_command_minutes <minutes>`.`` unless the command was stopped at the largest limit. The number is the same as for a command that times out at that limit. It is twice the larger of the command's limit and the backend's 5 minutes, in whole minutes. At a limit of 5 minutes, the advice names `ham config set run.report_command_minutes 10`. `EVIDENCE.md`, the pull request comment and the `Tests` line in `ham pull`, `ham watch` and the terminal app show the same line. Each shows `ham config set` once when the line includes advice. The report counts the command as neither passed nor failed.
- `ham models --server` lists the backend's Codex rows as `not available yet`. None of those rows can be selected. `ham doctor` does not count them. Choosing Codex with `--engine codex`, `default_engine` or `/engine codex` shows `Codex is not available yet; the engines you can choose are cline, opencode`. Nothing starts. Codex is planned for GPT models on Bedrock only.
- When a new worker runtime version ends in `FAILED` under `./setup.sh --update`, the deploy now says to fix the cause and run `./setup.sh --update` again. Setup deploys again because the backend's record says the deploy did not finish. A manual deploy still advises fixing the cause and deploying again, or using `--bump-worker-version` with `scripts/deploy.sh` to retry without changes. The failure line names the runtime, its version and its `FAILED` status. The line says the deploy did not move `live`. If `live` already serves a version, runs keep starting on it.

### Fixed

- The report now lists a guessed `cargo test` build as stopped rather than `NOT RUN` when the run's deadline or a backend-set overall report time cuts it off. A build that hits its own allowance first is still listed as `NOT RUN`. A deadline stop names `ham config set run.max_run_hours <hours>` instead of `run.report_command_minutes`. A stop at the overall report time names `ham config set run.report_command_minutes <minutes>`. For that stop, `EVIDENCE.md` also names the overall report time variable (`AGENTD_REPORT_BUDGET_S`).

## [5.68] - 2026-12-13

### Added

- `--prompt-file <path>` reads the prompt from a file. `--prompt -` reads the prompt to the end of standard input. New runs, `--check` starts and `ham continue` take both forms. On Linux, a prompt argument over 131,072 bytes fails with `Argument list too long` before `ham` starts. The prompt can take up to 6,225,920 bytes as counted in the request. A quote, a backslash or a line break counts twice. Only the final line breaks are dropped. `ham` exits `2` and sends nothing if you give the prompt more than once. The same refusal applies if `--prompt-file` has no path or names a folder or an unreadable file. It also applies to empty, blank or non-UTF-8 text. A prompt or request over the limit gives the same refusal. A file over the limit is refused before it is read. From standard input, `ham` reads at most one byte past the limit. The terminal app's message box and the `Options` box on the New run screen refuse a `ham` line that uses either form and name the shell form.
- `ham watch` shows the state of each message sent with `ham say` or from the app's message box. Line mode prints one line per message after the status line and again when its state changes. A waiting message reads `message <messageId> accepted: waiting for Cline to finish its turn`. A message delivered in turn 3 reads `message <messageId> delivered in turn 3`. A message that was never sent reads `message <messageId> never sent: <why>`. When delivery is unknown, the line reads `may have reached Cline ...`. With `--json`, the watch view includes a `messages` list. Its fields are `messageId`, `mode`, `state`, `shown`, `deliveredTurn`, `reason`, `why` and `status`. The `shown` values are `accepted`, `delivered`, `never-sent` and `may-have-reached`. Fields that do not apply are left out. The list does not carry message text. `ham runs --json` gives the same `messages` list for each run you sent a message to. Plain `ham runs` shows no messages.

### Changed

- GPT-6.2 Sol and GPT-6.2 Astra bill a whole request at a higher rate when its input passes 272,000 tokens. The cost of a run counts these rates. GPT-6.2 Sol rises from $2.20 input and $11.00 output to $4.40 input and $16.50 output per million tokens. GPT-6.2 Astra rises from $8.80 input and $44.00 output to $17.60 input and $66.00 output per million tokens. The cache rates double at the higher tier. A turn above the threshold can contain long requests or only short ones, so its cost is a range. When a turn's prompt tokens add up past the threshold, the delivery card shows the run as `USD at most <high>, at least <low>`. The run screen's header shows `$<low> to $<high>`.
- A new run or a `--check` start refuses a lone `-` as prompt text. On the command line it exits `2` without reading or sending anything. The refusal names `--prompt -` and `--prompt-file` in one sentence. `ham continue <runId> --text -` still sends `-` as text. `ham say`, `ham new-session` and `ham try-model` still take a lone `-` to mean standard input.
- When a run ends before the engine reaches a message, `ham watch` and `ham runs --json` show `shown` as `never-sent`. The run's sentence appears as `why`. For a delivered message marked not read, `ham say <runId> --status` reads `is delivered: never sent: <the run's sentence>`. The run shows `not read; the run ended before this message was reached` once per unreached message, oldest first. The notice appears whether the run runs out of time or ends for another reason. When nothing counted whether the message was reached, the notice reads `may not have been read; the run ended and nothing counted whether this message was reached`.
- `./setup.sh --doctor` checks one client and names it on a `Client checked: <path> (ham vN.NN)` line before that client's doctor lines. It uses the client in `--prefix` if supplied. Otherwise it uses the backend's install from the receipt if that folder holds this system's client. It falls back to the first `ham` on your `PATH` that is this product's client, or to `~/.local/bin/ham`. With two installs, the line shows which one the versions check used. `./setup.sh --status` names the same client on its `client:` line. The doctor prints `WARN client` if the receipt's folder holds no client of this system or another `ham` comes first on your `PATH`. `--status` prints the same words on a `warning:` line. These warnings do not change the exit code.

### Fixed

- A start retries a throttled Parameter Store read in the same request, up to 6 tries in 5 seconds. It returns `503` for that read only if it is still throttled after the retries. After an update that only writes the backend's release label, a new run can record the earlier label for up to 30 seconds.
- When the run's deadline or the report's overall time stops a test report command, the `Commands that finished:` sentence no longer ends with `and more; see evidence/test-report.json` when it already names every command that finished. A complete list names the first three finished commands and counts the rest. The list ends with `and more; see evidence/test-report.json` only when finished commands were cut.
- When a deploy makes a new worker runtime version, the runtimes stack runs in two passes. The first pass makes the new version and leaves each `live` endpoint where it is. Between passes, the deploy checks the new version every 10 seconds for up to 900 seconds. It prints a waiting line, then one line a minute while it waits. When the version reads `READY`, the deploy prints `deploy: runtime <runtime id> version <N> READY; live moves to it from version <M>`. The second pass moves `live` to that version. If the version ends in `FAILED` or is still in progress when the wait runs out, the deploy ends with `DEPLOY-FAIL runtime-ready <runtime id> <status>`. No pass moves `live` in that case, so runs keep starting on the old version. A deploy with no new version runs the runtimes stack once and waits for the runtime and its `live` endpoint to be `READY`.
- `./setup.sh --update` recovers a runtimes stack left in `UPDATE_ROLLBACK_FAILED` by an earlier update. The stack must carry the backend's `project` and `stage` tags, and every other stack of the backend must be complete. The plan, `--dry-run` and `--preflight-only` name the recovery without changing anything. After confirmation or `--yes`, setup names the resource whose rollback failed, its type and the reason CloudFormation gave. It waits while the newest version of a runtime in the stack is `CREATING`, `UPDATING` or `DELETING`. It checks up to `HAMH_SETUP_STACK_LOOKS` times, 120 by default. It runs `aws cloudformation continue-update-rollback` once, skipping only a `live` endpoint resource whose rollback has nothing left to do. It waits for `UPDATE_ROLLBACK_COMPLETE` before going on with the update. Setup says it leaves the settings record at `status=deploying` untouched during recovery. The retry also works as `HAMH_RUNTIME_PLATFORM=V1 ./setup.sh --update` to go back. If recovery cannot finish, setup prints one sentence naming the stack, its status, the blocking resource, its type and reason, and the next step. If the blocking version stays `UPDATING`, setup exits `7` without changing anything and says to wait before retrying. If the stack returns to `UPDATE_ROLLBACK_FAILED` after `continue-update-rollback`, setup exits `5`. Any other failed stack of the backend still makes setup refuse the update with exit `7`.

## [5.67] - 2026-12-12

### Added

- `ham say <runId> '<text>' --model <id|alias>` sends a message and asks Cline to use that model for the turn it starts. Use an id or alias from `ham models`. The run switches models in the same Cline session before sending the message, so Cline keeps the conversation. The switch appears on the run card. `summary.json` lists it with the class `requested`. The model stays preferred for the rest of the session. The service refuses a model the run cannot switch to or one outside its approved list, if set. It gives a one-sentence refusal and stores nothing. If the service has recorded that the run's worker cannot switch models, it refuses the message and does not send it. The refusal says to send it again without `--model` or start a new run on the chosen model. For a session that started before the backend was updated, the service takes the message, and it can go out on the model the run is on.
- `run.allowed_models` limits your runs to the models you list. Set it with `ham config set run.allowed_models opus,sonnet`. Use comma-separated ids or aliases. `ham` stores the full ids. The list applies to starts, switches after a model failure and `ham say --model`. A refusal names the model and the list in one sentence. With no list set, every model is allowed.
- `run.delivery_workflow_files` is off by default. Use `ham config set run.delivery_workflow_files true` to include files under `.github/workflows/` in pull requests from your next runs. `HAMH_DELIVERY_WORKFLOW_FILES=on` lets pull requests take files under `.github/workflows/` for every run of a backend. With the setting on, the run's detail, `EVIDENCE.md` and the pull request description name each workflow file in the pull request. A pull request still refuses a root `buildspec.yml`. A zip run takes both files whatever the setting says. Runs started by `ham resume` or `/retry` keep the setting from the original run. A backend that predates the setting refuses a start with it on. `ham` names the key and gives both ways to proceed.
- `ham tag <runId> <tag>...` adds or removes your tags on one run from a shell. It uses the words and rules of `/tag`. It prints the run id and the tags after the edit. With `--json`, it prints `runId`, `status` (`ok` or `unchanged`) and `tags`. It exits 0 if the edit is stored or nothing changes, 1 if the service refuses it and 2 if a word breaks a rule. Enter `/tag --run <runId> <words>` or `ham tag <runId> <words>` in the terminal app's box to edit tags on that run.
- `ham runs --q <text>` lists your runs that match the service's search, newest first. The service searches the first 2,000 characters of the prompt, plus the run's name, tags, ticket, model, repository, status, outcome label and run id. Every word must match, ignoring case. The query can have up to 8 words and 200 characters. Results come from every backend unless `--backend` names one. `ham runs --json` gives each run a `title` from the first nonblank line of its prompt, if there is one. The `title` is at most 80 characters, with blanks collapsed to one space.
- The harness checks for missing Python packages before the first prompt of each session. It uses the session's `python3` to check `[project]` dependencies and the `test`, `tests` or `testing` extra under `[project.optional-dependencies]` in `pyproject.toml`. If a package is missing, the first prompt starts with a line naming the extra, the missing packages and the command to install them. The harness installs nothing itself. The backend setting `AGENTD_DIRECT_TEST_EXTRA_LINE` controls the line and is on by default. No `ham` setting changes it.
- The worker runtime uses `V1` by default. `HAMH_RUNTIME_PLATFORM` can select `V2`. On a backend managed by `setup.sh`, `HAMH_RUNTIME_PLATFORM=V2 ./setup.sh --update` switches the runtime to `V2`. A later `./setup.sh --update` keeps `V2` without the variable. Run the same update with `V1` to switch back.

### Changed

- When `run.delivery_workflow_files` is off and `HAMH_DELIVERY_WORKFLOW_FILES` is not `on`, the delivery of a pull request run that changes a workflow file is refused. The reason names the setting.
- Cline puts changes that would be refused at delivery under `.ham/held-back/` in the work tree. The folder is in the saved copy from `ham pull <runId> --snapshot`, the delivered branch and the zip. Under "What the run held back", `EVIDENCE.md` and the pull request description list the file count, the first 20 paths and where the files are kept.
- A backend that predates tags at start refuses `--tag` without starting a run. `ham` exits 1 with one sentence that points to `ham tag` and `ham update`.
- If the review round changes a file outside `.ham/`, the default review prompt asks Cline to rerun every goal check on its final commit. Cline's last message gives a new VERIFY table for that commit. The table lists each check's command, exit code and last output line. When the delivered head differs outside `.ham/` from the head at the start of the round, a notice says that goal checks from before the round ran on an earlier head. The notice appears in `EVIDENCE.md`, the pull request header and the run screen.
- An `unfinished-claim` stop gives the error or status of the round after Cline claims the goal is complete, or says the round ended with no message. The run delivers and stays `complete`. `ham runs --json` gives the stop in `statusReason` after `unfinished_claim: `.
- Each test report command has its own time limit (`run.report_command_minutes`), 5 minutes by default. A command that goes over its limit is stopped on its own. Its result is listed and the next command starts. The report has no overall time limit unless the backend sets `AGENTD_REPORT_BUDGET_S` for the checkout and all commands together. Without that limit, only the run's deadline ends the report early.
- Each test report stop names the rule that caused it: the command limit (`run.report_command_minutes` and `AGENTD_REPORT_STEP_S`), the report limit (`AGENTD_REPORT_BUDGET_S`) or the run's deadline (`run.max_run_hours` and `--max-run-hours`). If a command is stopped, the notice also shows exit codes and passed and failed counts for the commands that finished. It names the first three commands that finished and gives a count for the rest. `ham pull`, `ham watch` and the terminal app show the setting that would have changed the stop. For the run's deadline, they show `ham config set run.max_run_hours <hours>`.

### Fixed

- Test report commands use a short temporary folder made for the report. This lets Unix socket paths in `TMPDIR` fit the system's 107-byte limit. The first command's line in `EVIDENCE.md` says where the commands ran.
- `ham update --check` reads the commit in a folder of its own under `TMPDIR` or the system temporary folder. It removes that folder after the check. The check works from any folder. If `ham update` goes ahead and cannot write to the download folder, it exits 1 before changing anything. The error names the folder and points to `ham config set download_dir <folder>` or `HAMH_DOWNLOAD_DIR=<folder>`. A copy of the same commit that an earlier update kept there is checked and used without writing to the folder.
- When port 3130 is taken, the tool server uses another free port that Cline can connect to. The local server that the `ham-research` command calls listens on port 3129 or another free port that Cline can connect to.

## [5.66] - 2026-12-12

### Added

- By default, `run.content_filter_other_vendor` switches a run to the similar model listed for another vendor after a content filter blocks every model the run can use from its own vendor. The switch appears in the run's events and summary. The other vendor's model for Claude Opus 5.5 and Claude Sonnet 5.5 is GPT-6.2 Sol, on both engines. Claude Fable 5.2 and GPT runs get no step to another vendor after a content-filter block. With `run.content_filter_other_vendor = false`, the run ends after the last model of its own vendor is blocked. With `run.content_filter_switch = false`, the run ends at the first block. Older stages refuse starts with `run.content_filter_other_vendor = false` and point to `ham update`.
- `run.watch_session` names the watch session that new runs, `ham continue` runs and follow-ups from the terminal app join when the stage accepts the run. `--session` overrides the setting for one start. `ham watch --session <name>` reports the run even if it ended before the watch started. The start line names the session the run joined. With `--json`, the start line includes `watchSession` and `watchSessionSource`.
- Each `transition` line in `ham watch --session` gives `readiness` and a sentence in `text` that says what to do next. The `key` for `--ack` is `<runId>:<transitionId>` and stays the same on every read of the stage. Notices do not move holds, start or resume runs, or acknowledge transitions.
- `ham doctor` shows the limits that can stop a run, the use measured against each limit and where both numbers come from. The new lines are `quota-use`, `session-limits` and `throttled-runs`. `throttled-runs` lists your active runs whose current session holds a throttled retry, with the model and retry count. It shows `WARN` from the first throttled retry. The new lines show `PASS` or `WARN` without changing the exit code. Older stages omit these lines.
- The terminal app shows the throttle warning under the header on a run's screen and in the title row on the Runs screen.
- The Cline setting `context.window_tokens` takes a positive whole number to lower the input window. Use `max` or leave the setting unset to keep the proven limit. If the number exceeds the selected model's context window, the stage refuses it and names the model and its window. Set it with `ham engine cline set context.window_tokens 32000` or the `Context window` row of Settings.
- From the first session, the harness keeps an exact copy of your prompt in `task.md` and every message you send that reaches Cline in `user-messages.json`. After Cline compacts the conversation, the next prompt in that session asks it to reread both files.
- `/engines` lists Codex as not available yet. Trying to choose it with `--engine codex`, `default_engine` or `/engine codex` says it is not available yet and starts nothing. Codex is planned to run only GPT models on Bedrock.
- `docs/engine-onboarding.md` names the file to change and the test for each step of adding an engine. It uses Cline, OpenCode and Codex as examples.

### Changed

- `ham rules init` replaces `continue.md` with the current default if the file exactly matches an earlier default. It keeps files you edited.
- With two or more backends, `ham decisions` asks all of them at once and gives each 15 seconds to answer. It lists decisions from the backends that answered in `config.toml` order, with the backend after each run id. `--json` gives each decision a `backend` member. `--download` adds a `- Backend:` line to each section. The command writes one line to standard error for each backend it could not read. It exits 1 if any backend could not be read and 0 if all answered.
- With two or more backends, each deployment gets a runway line counted from its own runs. The ask for more work uses that deployment's runway and asks nothing at or above the setting. A backend whose run list could not be read gets no runway line and no ask.
- With two or more backends, `ham runs --no-runway` still names backends that did not answer or whose run lists could not be read on standard error.
- When two backends reach the same stage, `ham runs` lists each run once and names both aliases. It treats the backends as one stage if their lists share a run and neither lists an older run the other lacks. With `--json`, `backend` gives the first alias and `aliases` gives all aliases. The Runs screen shows one row per run with both aliases. That stage gets one runway line, and one ask for more work when an ask is due, both naming both aliases.
- A command for one run on a stage that two backends reach uses the first alias in `config.toml`. `ham resume --all --dry-run` plans the run once and names both aliases. With `--json`, the plan gives the first alias in `backend` and all aliases in `aliases`.
- The stop digest that an operator reads in S3 holds at most 256 KiB per stop. A stop that a JSON-RPC error ended includes `providerError`, and `stderrTail` keeps whole lines from the end of the engine's error output.
- `ham config docs` prints the settings reference with engine-owned entries marked by their file.

## [5.65] - 2026-12-11

### Fixed

- Updating a stage no longer fails while building the worker image.

## [5.64] - 2026-12-11

### Added

- `--tag kind:value` adds tags to a direct run from the start. Repeat it; a run takes at most 12 tags you added. It works with `ham continue <runId>`, held starts and `--check`, but not the New run screen. Retries and resumes preserve both tags and removals.
- `ham run --every` repeats a direct run on a schedule. Use `day`, `week` or 1 to 720 whole hours with `h`. The first run starts at `--start-at` or after one interval, and `--until` ends the series; `--every` cannot be given with `--after`. Each run is billed separately and can overlap the next. An `--attach` file that does not fit in the request prevents the series from starting. Older stages refuse the start rather than drop the schedule.
- `ham runs` and the Runs screen show when a waiting run repeats and when its series ends, if set. `ham runs --json` includes `schedule`, `scheduledFrom` and `seriesId` where applicable.
- `ham cancel <runId>` stops a repeating series when it cancels the waiting run. `ham cancel --json` then includes `seriesStopped`. Cancelling a run that already started leaves the next one waiting. Older clients must update to cancel either the waiting run or a run in progress.
- After a missed time, a repeating series runs once when the stage is available again, then returns to its original schedule. If the stage cannot schedule the next run, the current run continues and records `series-stopped`. The last run of a series with `--until` records `series-ended`.
- `ham costs` and `/costs` show the estimated cost of your own runs by model, run or UTC day of creation, including the prompt-cache share. `--since` and `--until` set inclusive bounds, and `--json` gives the totals as data. `GET /v1/costs` serves the caller's totals. With several backends, the command combines their totals. The totals are lower bounds when the stage could not read or price one of your runs or a backend did not answer. `--backend <alias>` reads one backend.
- The delivery card's `Cache` row shows how much of the run's estimated cost came from prompt-cache writes and reads. It appears only when the stage reports a nonzero cache cost.
- `--ref <tracker>:<key>` records a ticket on a run. `--ref-url <address>` requires `--ref` and accepts only an HTTPS ticket address without a user part, query or fragment. A follow-up by run id inherits the ticket unless it sets its own `--ref`. Older stages refuse starts with `--ref` and point to `ham update`.
- `ham runs --ref <key> [--probes]` lists your runs for a ticket, oldest first, across backends and regardless of outcome. It matches whole keys and includes `externalRef` with `--json`. A line on standard error names each backend that did not answer or whose list could not be read. The Runs screen also accepts a `ref:` filter.
- `run.same_ticket` controls what a start with `--ref` does while one of your own runs for the same ticket is active. It takes `allow`, `warn` or `refuse`, with `warn` by default. The Settings screen shows it as `Same ticket`.
- When a ticket has earlier runs, a start with `--ref` attaches `earlier-runs.md` listing up to five of the most recent. It uses `earlier-runs-2.md` if an attachment is already named `earlier-runs.md`. If the list does not fit, the run starts without it and says so.
- `ham continue --ref <key> [<text>]` continues the newest delivered run for a ticket, skipping review runs. It names the run it chose and starts nothing if it cannot read a backend's list or the delivered run's record.
- `ham lifecycle story <file> [--json]` checks a Markdown story for acceptance criteria, test criteria and edge cases. It also reports whether the story has a goal and a `Must not change` section. The check is advice and never blocks a start.
- The lifecycle pack 1.27.0 adds `lifecycle-adr` for architecture decision records. When used, the skill tells Cline to list the decision records it consulted in a section of `.ham/lifecycle/GOAL.md` and in its final message. `ham rules init` installs eight skills, leaving room for 24 of your own within the 32-skill limit. With `--skills-as-rules`, the files run from `21-lifecycle-research.md` to `28-lifecycle-adr.md`.
- When reporting is enabled, both delivery zips include `RISK.md` and `evidence/risk.json`, and `ham pull <runId> --artifact evidence` includes `RISK.md`. The advisory report scores the delivered diff by fixed rules, gives a disposition and separates the commands the harness ran from those the run reported. A flattened export instead carries a `RISK.md` notice that the report could not be computed, with no disposition. The report changes no outcome or delivery.
- The risk report reads `.ham/policy/pr-risk.toml` from the commit the run started from. `.ham/policy/path` can point to another file. The policy can adjust weights, thresholds and hard stops, or turn the report off.
- With at least one `[[backend]]` table, `ham config` and `ham config show` list the backends and mark the selected default. The listing includes the top-level backend when `apiEndpoint` is set. `ham config show` puts them in a `Backends:` block. Both commands include `backends` with `--json` and read the file without contacting a stage.
- The Tokens/USD line of the run card shows a US dollar figure for runs on GPT-6.2 Sol, GPT-6.2 Astra and GLM 5.3 instead of `unknown`.
- `ham runs --json` adds `sessionGap` for active runs without a responding session. The Runs screen shows `cancelling` or `session silent` in its STATUS cell and finds those words with `/`. For the last watched run, the cell can also show `session lost` or `session ending` while its reading is less than two and a half minutes old.
- The run screen shows `session asked to end` beside the status and explains when it happened, what work was saved and what happens next. The service calls the session lost no later than 600 seconds without a heartbeat. It starts a new one if time remains, unless a cancel was recorded or this is the third consecutive session loss.
- The run screen shows when a copy of the work is late or could not be saved. The Runs screen also shows it in the STATUS cell of the last watched run while that reading is fresh. `ham watch --json` includes `copyLate` with `since` and `lastSaved`.
- `ham` suggests other backends when a start or `--check` is refused because the model quota is 0. `ham watch`, and a start that follows its run, name the other backends when a `--compute instances` run ended blocked because EC2 had no free capacity. The hints go to standard error. Runs never move automatically, and a run that follows another stays on its backend.
- A goal-loop run that stops on a question without changing any files can ask before it ends when `--input-wait` is above 0. Answering sets the goal again and lets the loop continue.
- The run's status block shows a `Region` line below `Route` after a model switch. It shows the Region and profile kind from the client's model list, or `not in this ham's model list` for an unknown route.
- `ham models --server` lists the stage's routes in a `Routes` block, in the order used to build failover lists. It names each route's Region, profile kind and smoke record status. `--json` includes `routes` and explains in `routesGap` why alternate profiles are not listed.
- A start with `--compute microvm` or `run.compute` set to `microvm` warns on standard error when its `--test-command` file runs `cargo`. A Rust build may not fit in about 1 GB of session storage. The warning does not block the start.
- Cline runs report conversation compactions after a prompt is answered successfully. The notices give the reason, estimated token counts and message counts. Only the first notice per answer gives the trigger set by `context.compaction_trigger`. Each answer lists up to eight compactions and counts the rest.
- `README.md` adds `What people ask most` to explain how runs continue while your laptop is offline, handle Bedrock errors and recover after interruptions.
- `Where your data goes` explains which services process and store run data, where they do so and how long they keep it. The user guide has the full explanation and `README.md` has a shorter version.
- `scripts/deploy.sh` applies and verifies `auto-delete=no` automatically on test stages to keep resources out of automatic cleanup. A failure stops the deploy before it writes digests. `HAMH_KEEP_TAG=off` skips the step.
- `scripts/keep_tag.py` can list, apply and verify keep tags by hand on a test stage. Use `plan`, `apply` or `verify` with `--stage <name>` to limit the operation to one stage.
- The `./setup.sh --update` plan estimates build time from the phase timings of the last measured update of the same kind on the same stage and machine. Without a match, it keeps the fixed range. Setup records the build phase times and separately prints and records total elapsed seconds from setup start through client installation.
- `runtimePlatform` in `accounts.json` selects `V1` or `V2` for the microVM worker runtime. `V1` remains the default, and Instances compute stays on `V1`. `setup.sh` rewrites the account file it generates on every full setup run (`--update` included) without this field, so `V2` cannot be kept on a setup-managed stage.
- `HAMH_RELEASE_LABEL_READ_MS` sets how long the stage waits for its release label before reporting the version it was built with. It takes 100 to 5000 whole milliseconds and defaults to 500. An update that omits it keeps the earlier value. Missed reads log `releaseLabelMiss` and `limitMs`.

### Changed

- With several backends, `--after <runId>` starts on the backend that holds the run it waits for, regardless of `default_backend`. Held starts and `ham continue <run id>` reject a mismatched `--backend` before sending the start. A run cannot continue a run on one backend and wait for one on another.
- With several backends, a `--repo cc:<name>` start or `--check` with no named backend or earlier run uses the backend whose allowlist contains the repository. If several match, `ham` asks you to choose with `--backend`. If none matches, it uses `default_backend` when set. Naming a backend skips the lookup.
- A start refused for its repository suggests other backends whose allowlists include it. `--check` gives the same hints only for `allowlist`, `allowlist-target` or `repo-names` refusals, not for a refusal solely about a `--new-repo` name or the repository scheme. Hints go to standard error without changing the exit code.
- When no backend holds a run, `watch`, `cancel`, `say`, `pull` and `clone` name the backends they asked in the not-found message.
- With several backends, `ham resume --all --dry-run` names each run's backend, including for skipped runs. A run that cannot be placed shows `(its backend is not known)` in text, and its `backend` is null with `--json`.
- The open box (`Ctrl-O`, `/open`) searches all backends at once and shows the newest hits first with their backend aliases. It keeps available hits when a backend fails or times out. `Enter` opens the hit on the backend that holds it.
- The New run screen uses the selected backend's model list and defaults unless you chose a model or engine yourself. `r` on the Backend box refreshes the list. The form keeps its start-up defaults for its original backend while the list is pending or unavailable. For another backend, it keeps the current selection during the read and offers the client's model list only if the read fails.
- Without a run id or `--backend`, `ham watch` follows the newest run across backends, leaving out probes. It names the run and its backend on standard error and warns if a backend did not answer.
- `ham watch --session <name>` follows the session across all backends unless you specify `--backend`. It reads each backend independently, labels run lines by backend and reports each backend's status. `--oldest` waits for complete reads before choosing a transition, and `--ack <runId>:<transitionId>` goes to the backend that holds the run.
- With `[[backend]]` tables in `config.toml`, `ham update` updates all configured backends in config order. It checks the client version once after the last setup that takes effect, if any. One confirmation covers the update. A backend that cannot update does not normally stop the others. The `--check` output and final summary show the result for each backend, and the update leaves `config.toml` unchanged.
- The terminal app's update notice uses the oldest version reported by the backends. A backend that has not reported a version does not trigger the notice.
- With several backends, `--check` on a backend that predates the start check names the backend and its reported version, or says no version was reported.
- `ham doctor` labels its lines and `allowlist` entries by backend when checking several backends. It checks them in parallel and keeps the results from those that answer. With one backend or several, it reports refused connections without retries and explains in the `versions` line why a version could not be read.
- `ham say <runId> '<text>' --next` queues a message for the first prompt while the first session is starting. `--now` sends nothing at that point and suggests `--next`.
- Cline's code search accepts snake_case names for arguments. It refuses two spellings of the same argument in one call. Usage messages give the rule and name the argument when its name can be shown.
- A follow-up pull request explains in its description when the earlier pull request was squash-merged. The old changes are listed again even though their content is already in the destination branch.
- A delivery retry keeps the follow-up pull request's original destination. It opens no new pull request if the destination was deleted or if it was the earlier run's branch and moved outside this run's history. A fast-forward merge of the first attempt's pull request still lets the retry recover that pull request.
- The worker log reports the number of refused writes in a stretch when writing resumes. It gives the time from the first and last refusals to the next write, not an exact outage duration.
- OpenCode uses a `contextTokens` window of 900,000 for GPT-6.1 Sol, GPT-6 Astra, GPT-6.2 Sol and GPT-6.2 Astra, so it compacts earlier. Cline keeps 920,000.
- GPT-6.1 Sol and GPT-6 Astra have a long-context price tier above 272,000 input tokens. When the recorded totals cannot show whether a single request crossed the threshold, the delivery card, run screen and `ham costs` show a range. `ham watch --json` and `ham pull --json` give the bounds as `usd` and `usdHigh`.
- An OpenAI session switches only to a route in the same Region that is not a `global.` profile. The run explains which routes it skipped and stops switching if none are left. A new session can still start on any route.
- A run whose last session sent no record of the files it saved at its end now ends `stalled` with `no_end_record` instead of `complete`. Its last saved copy is in the zip and available through `ham pull <runId> --snapshot`. Recorded cancels and runs ended by someone else keep their outcomes.
- `00-my-rules.md` explains which rules get a date stamp. Index entries, descriptions and folder listings do not. `ham rules init` replaces an unedited earlier default and keeps files you edited.
- The default `review.md` no longer sets a time box. The review stays within the run's limits, and the prompt asks for full tests of each package it changed. The prompt allows `NOT RUN` only if the session cannot run a check or a point 5 revert try reaches its chosen limit. `ham rules init` replaces an unedited earlier default.
- The report for `--test-command <file>` or `.ham/test-command` has a 64-step limit, with no separate cap on test commands. A local server the report starts for the repository's Compose file counts toward the 64. A local file with more than 64 commands is refused. For a repository file, the report runs the first commands that fit and says what was left out. `EVIDENCE.md` and the pull request list up to 16 steps, and `evidence/test-report.json` lists every step.
- `LC-4` in `lifecycle_check.py` lets a run remove assertions it added when the base is known. It still fails if the count falls below the base or if the drop from the peak comes from removing assertions the run did not add.
- `./setup.sh --update --allow-active-runs` can update the worker runtime while runs are active. Runs whose first session has started keep that worker version until they end. Runs starting after the update use the new worker. A held run waits for the new worker if the older worker cannot read its request. The update stops if it cannot read a run's pin or still serve its worker. `scripts/deploy.sh` accepts the same option and lists the active pins.
- `./setup.sh --update` prints its active-run check immediately and gives progress every 10 seconds during pauses while it has found no run.
- Every deploy waits for runtime operations before changing the runtimes stack and for the runtime and its `live` endpoint to be ready afterward. Each wait takes up to 900 seconds. The deploy retries its own AgentCore calls up to five times on `ConflictException`.
- The Rust Lambda build in `scripts/deploy.sh` normalizes compiler paths and turns off incremental compilation to help unchanged builds produce matching binaries from different folders. Paths with spaces are not remapped.

### Fixed

- `sha256sum -c MANIFEST.sha256` passes when an unpacked source zip contains symbolic links in `src/`. The manifest lists `LINKS.json` instead of the links themselves. `LINKS.json` records each link path and its exact target.
- Quiet Cline sub-agents and commands no longer trip the silence limit while they are running. The silence clock resumes when they finish. OpenCode is unchanged.
- A new session starts its event ids above the stored ids in its shard when the first heartbeat returns the latest one within 5 seconds. This prevents readers from skipping new events when the clock has moved back. Without that answer, ids still start from the clock.
- `LC-4` in `lifecycle_check.py` no longer counts mentions of skip markers in shell scripts or quoted strings as added skips. It allows `skipTest`, `pytest.skip` or `t.Skip` only with a message starting `NOT RUN:`, immediately after an added, recognized missing-tool guard. Other added skips still fail the check.
- `docs/user-guide.md` clarifies that `at` in `savedCopy` and `copyBefore` marks when the copy began, not when it was stored. In `ham watch --json`, `storageNotices` name the newest copy stored before the session's first refused write, or the copy the session started from.
- Commit-order refusals from `./setup.sh --update` now print a retry command with the affected stage's options. When the stage runs a commit newer than main's, `ham update` and `ham update --check` name the whole command line that takes the stage back; when a backend runs a version that main does not have, `ham update` names one setup command to run in a clone of main, with `--stage <stage>` for a stage other than direct.

## [5.63] - 2026-12-09

### Added

- With the lifecycle pack, a run records upcoming choices only you can make, aims for about 24 hours' notice, and keeps working on its own pick. Records go in `.ham/decisions/<slug>.md` by default, with the folder named in `.ham/records` replacing `.ham`; runs write none in the quick flow or when `.ham/records` says `off`. An `Answer:` line closes the record.
- `ham decisions` lists open decisions from your runs, earliest `Needed by:` time first. `--json` prints one JSON document, and `--download <file>` saves all open decisions to one Markdown file. The stage keeps up to 16 records per run, each at most 768 bytes.
- `ham watch --session <name> --oldest` waits for an unacknowledged transition, prints the oldest one, and exits. Each call prints the same transition until you acknowledge it with `--ack`. You cannot combine `--oldest` with `--once` or `--ack`.
- `ham runs` prints the estimated hours left for queued and working runs and when the queue will run out in local time. The estimate goes to standard error, and `ham runs --json` includes it as `runway`, or `runways` with multiple backends. `--no-runway` leaves it out.
- When the runway's shown hours are below `run.runway_ask_hours`, `ham runs` suggests a command to queue work. The setting takes 0 to 720 whole hours (24 by default, 0 off), and `--no-runway` leaves the ask out in either format. In `ham runs --json`, `runwayAsk` holds `belowHours` (the setting), `hours` (the shown hours), and `after` (the run expected to end last, left out when nothing is queued).
- `EVIDENCE.md` adds `What the end commit took in` only for a final bundle delivery whose run summary reports a harness commit at session end and records the delivered head as the session's final head. It counts new, changed and removed files, lists up to 20 paths, and names the commit below it. The pull request description includes the same section if it fits.

### Changed

- `ham say <run> '<text>' --next` now works on a run waiting to start with `--start-at` or `--after`. The stage stores the message for the coding agent's first prompt. On such a run, `--now` exits 1 and sends nothing.

### Fixed

## [5.62] - 2026-12-09

### Added

- A start with `--session <name>` registers the run in a watch session on the stage. `ham watch --session <name>` reads only the stage and prints each unacknowledged transition once. Watching does not resume runs, download artifacts, or answer runs.
- Session watches report held, waiting, lost, paused, stalled, blocked, limited, complete, cleared, and stopped transitions. Each entry gives the transition reference, reason, zip artifact reference and SHA-256, pull request, and next command.
- `ham watch --session <name>` prints a heartbeat line every `--heartbeat` seconds. It prints a stale line and exits with status 1 after `--stale-after` seconds without a complete read. Use `--once` to read the session once.
- `ham watch --session <name> --ack <run>:<transition>` records an acknowledgment on the stage so later watches omit that transition.
- A start with `--check` asks the stage whether it would admit the repository without starting a run. It prints `admissible` or `refused`, with each reason, who should act, and what to do. It exits with status 0 for admission or 1 for refusal.
- `ham continue <run> --review [<text>]` starts a follow-up that reads the delivered change with the review round off. It writes only `review/FINDINGS.md` and delivers the review as a zip. `ham pull <review-run> --artifact findings` writes the report and a record tied to the reviewed commits.
- `ham say <run> --status` lists every message you sent with its stored state and reason. It works after the run ends.
- The setting `ui.signed_links` and the variable `HAMH_NO_SIGNED_LINKS` print links in `ham pull`, `ham pull --json` and `ham watch` without their signed query and name `ham link <run>`. The zip still downloads.
- Repositories can supply `linux/arm64` container images as a toolchain in `.ham/toolchains`. In a `microvm` session, `ham-containers import <folder>` loads the images listed in `images.json` without a registry. `ham-containers check --image <ref>` reports a missing runtime, a missing image with its import command, or insufficient disk space.
- The `model-quotas` check in `ham doctor` warns about each model with a zero or unreadable tokens-per-minute quota. A start on a model with a zero quota is refused with that reason.
- Set command grace for one run with `--command-grace-minutes <minutes>` on a start, its settings row, or the terminal app's Options box. The range is 0 to 1440 minutes.
- The default rules have a Commit identity section: a run commits with the session's existing Git identity and sets no other for the repository's commits. Tests can still set an identity in scratch repositories they create.
- For Python projects without `requirements.txt`, the clean-checkout test report installs `[project]` dependencies and the `test`, `tests`, or `testing` extra from `pyproject.toml`. It does so before running test commands from the lifecycle log or goal card.

### Changed

- The no-progress rule counts command grace from the later of the last file change and the start of the newest command. Grace cannot extend beyond twice the grace period measured from the last file change. The final turn names the stop rule, and `harness-run-limits.md` lists the run's limits beside your rules.
- A `--next` message sent during a retry after a provider failure goes out on the next try of that retry chain. `ham say` and the terminal app show the current try, the total tries, and when the message will go out.
- Messages rejected before delivery because a run ended now appear in `ham watch`, the terminal app, and under “Messages not delivered” in `EVIDENCE.md`. Each entry shows the stored state and reason.
- The 20-minute no-progress stop message now shows both counts the rule used.
- `ham runs --json` now includes the goal loop's stop result for finished runs.
- A run's record now notes if the time limit ended the run before its lifecycle self-check.
- A run held with `--after` starts as soon as its predecessor delivers.
- Run names and pull request titles use the `Task:` line when the prompt has exactly one such line.
- Instructions for `ham resume` explain that runs started with files uploaded by `ham` continue with `ham continue <run>` and the same `--attach`. `ham runs` shows held runs in the `held` phase.
- Before refusing an update because runs are active, the deploy prints one line per active run explaining what the new worker runtime version would do to it.
- A digest in `.ham/toolchains` can be followed by spaces or tabs and a `#` comment. Filling a toolchain prints that format.
- `bubblewrap` now runs in Instances sessions.
- A refused `--compute instances` start now ends immediately with “Cline did not start” and the reason for refusal. It no longer reports a lost session.
- A repository name refusal now shows a working command to allow that name.
- The stage name `integrate` is now reserved.
- When a run switches models after provider failures, the second line of its pull request description shows the run ID, chosen model, model it ran on, switch count, and wall time. A paragraph below lists each try's model and the failure that led to the last switch. If the paragraph is cut for length, it goes in a pull request comment.
- When the run summary lists prompt tries, `EVIDENCE.md` includes a `Tries of the prompt` section. It lists each try's number, kind (`prompt`, `resume`, `instruction`, or `fresh_session`), start and end times, model, and result. Failed tries also show the failure detail.
- When a run merges another run's branch, it puts that branch's record files unchanged under `.ham/lifecycle/runs/<run id>/`. The `lifecycle`, `research`, and `context` folders keep their names. This avoids record-file conflicts when merging parallel runs from the same base.

### Fixed

- The clean-checkout test report no longer reruns commands from lifecycle log rows already present at the run's base commit.
- The Tests line keeps the first failing command's exit code in lists joined by `;` or newlines.
- The test report records a `pytest -x` stop caused by a test module import failure as a collection error, not as failed tests.
- `ham status <run>` and other unknown commands given a run reference now suggest the closest commands instead of reporting a prompt error.
- When no test command is found, the reason names the Python test file patterns and the records folder that were checked.

## [5.61] - 2026-12-08

### Added

- The toolchain store keeps pinned toolchain archives for each stage. Fill it once with `scripts/toolchain-store.sh fill`. Check it with `scripts/toolchain-store.sh check`.
- A repository lists the toolchains it needs by SHA-256 in `.ham/toolchains`. The run reads that file from its base commit.
- Before the engine starts, the run downloads each toolchain archive. It checks the size and SHA-256 against the archive's record. It then unpacks the archive into the engine's home folder.
- The run adds the toolchains' `bin` folders to the end of `PATH`. It sets `HAMH_TOOLCHAINS_DIR` to the toolchain folder.
- If the run refuses a toolchain, it stops before the engine starts. The message names the toolchain and gives the check command.
- Large toolchains need `--compute instances` for enough disk space.

### Changed

- `--read cc:<name>` now brings the branch and its history into the session's clone. The branch appears as `read/<name>/<branch>`. The run first checks that the history fits on disk.
- The folder copy from `--read cc:<name>` stays. The engine can now merge, cherry-pick or diff the copied branch. Delivery takes changes from that branch only if the engine merges them into its own.
- Cline's idle limit per model request is now the run's silence limit minus 120 seconds. The default silence limit of 900 seconds gives an idle limit of 780 seconds. The old idle limit was about 360 seconds.
- If Cline's idle limit ends a try, the report gives that limit. It also gives the silence limit used to set it.
- The run now writes git's safe folders to the engine's home `.gitconfig`: the repository, what is inside it and what is inside the run's temp folder. This replaces `GIT_CONFIG_*` variables, which `simple-git` 4.1 and later reject.
- Commands that set their own `HOME` or `GIT_CONFIG_GLOBAL` run without those safe folders.
- The no-progress rule checks tool calls in a 20-minute window. It now ends a run only if at least half count as no progress. The old cutoff was one in six.

### Fixed

- A run now delivers its last commit if the engine leaves `HEAD` off the run's branch. Delivery used to fail even when the run's saved copy held the work.

## [5.60] - 2026-12-08

### Added

- Added `--fetch-branch <branch>` to runs with `--repo cc:<name>` and to `ham continue`. Use it up to eight times to fetch branches from the run's own repository. The branches appear in the session clone as `refs/remotes/origin/<branch>` before the engine starts, ready to merge, diff or cherry-pick. A missing branch stops the run before a session starts. The client, service and stage give one-sentence errors for duplicates, `HEAD` or branches under `HEAD`, branches that nest with each other or the base branch, and use with `--s3-only` or `--new-repo`. Delivery includes fetched changes only if the engine merges them into its own branch. Older stages reject the option and point to `ham update`.

### Changed

- A run queued with `--after <runId>` starts only if the named run delivers with an engine-reported done outcome. If it delivers with another outcome, the queued run does not start. `ham runs`, `ham runs --json` and the Runs screen show which run it waited for and that run's outcome.
- The 20-minute no-progress rule no longer ends a run if fewer than one in six tool calls in that window count as no progress. Repeated-call loops still end with the same message.
- Reserved `fetch` as a stage name because the harness uses it in generated names. Setup, teardown and other scripts that take a stage name now reject it.

## [5.59] - 2026-12-07

### Added

- A turn blocked by the provider's content filter at `xhigh` or `max` now tries the same model once at `high` before moving to the vendor's next model, with Cline as with OpenCode: the pinned Cline build offers the session's reasoning effort as a setting. The run card's `Detail` line and the live notice show the retry. `run.content_filter_lower_effort = false` turns it off; an older stage that does not support the setting refuses it and names the key.
- The clean-checkout test report now lists each Compose service with an image for which it starts no local server, such as `redis`, `mysql`, or a second `postgres`. Each gets a `NO STAND-IN` line on its first step, up to 8 and then a count; `EVIDENCE.md` names up to 3 and counts the rest, and the summary sentence counts them all. Exit codes and counts stay as the commands gave them.
- `./setup.sh --status` and `./setup.sh --doctor` now report the stage's research provider. With no Tavily key stored, they say that search uses AgentCore Web Search and page fetch is off, and name the command that stores a key. The doctor reports this as a `WARN` without changing its exit code.
- A deploy now prints the stage's `HAMH_SLICE_DEADLINE_S` in a `deploy: session limit` line and keeps the value in its record. While the limit is shortened, it repeats the reminder before `DEPLOY-PASS`.

### Changed

- The lifecycle rules and the `lifecycle-check` skill now run the self-check by one exact path, `python3 "${HAMH_ENGINE_CONFIG_ROOT:-.agents}/skills/lifecycle-check/scripts/<script>"`, and never a copy found elsewhere in the repository. When the run's skills include `lifecycle-check`, the first prompt starts with a line that names the placed script's full path.
- The worker's end-of-run uploads for the bundle, `summary.json`, the test report, and a recovered bundle now get 120 seconds plus one second per MiB, up to one hour, so a large bundle on a slow path is not cut off and sent again. `AGENTD_DIRECT_UPLOAD_MAX_S` sets that ceiling from 120 to 86400 seconds; other uploads keep their fixed limit. The turn's error names a bundle or summary conflict only once.
- `ham watch` now prints each notice about your messages once, and `ham watch --json` lists them as `messageNotices`. During goal-loop follow-up rounds, a message row reads `waits for this round to end`. The worker log now says `1 round ended`.
- After a stop, `ham watch` gives the request time and says when the service reads back the session's storage. `ham watch --json` reports the stop request time as `endRequestedAt` and keeps `cancelRequestedAt` in the last object after the run ends.
- `ham pull <runId> --read-back <n>` prints only a notice if the session was not read back. The run card's `Saved` row says when `ham pull <runId> --snapshot` downloads newer files that the service read back.
- The run card's `Tokens` row says how many sessions reported no usage and were left out of the total. The first `Runs` screen shows the selected run's cancel or silence note before the mouse hint.
- A run now reuses a tech tag from your tag list only when the prompt names it, so a prompt that names only JavaScript does not get `tech:shell`. A dotted name such as `Node.js` matches `tech:nodejs`. Once you have 50 runs, the tag list leaves out tags held by 30 percent or more of them.
- `run.remove_earlier_records` now also covers a new run on a branch that has merged an earlier run's pull request, or one started with `--base harness/<runId>`. Before the first prompt, it removes files written only by runs under `.ham/lifecycle` and `.ham/research` from the work tree in a separate commit named in the pull request; squash-merged files and files you committed stay. With the setting off, the first request now sends `removeEarlierRecords: false` too, which older stages refuse.
- When no test command is set and the report tries `cargo test`, a timeout while it is still building counts as `NOT RUN`, not a pass or fail, even if only the end of the output was kept. The command gets the full step limit by default; `AGENTD_REPORT_GUESS_BUILD_S` (1 to 27900 seconds) sets an earlier stop. The notice suggests a narrower command in `.ham/test-command` or `ham config set run.report_command_minutes <minutes>`, with the advised minutes filled in by `ham pull`, `ham watch`, and the terminal app.
- When the stage lists models from more than one engine, `ham models --server` starts with an engine column and names each row's engine under `Notes:`. The `*` marks only the row for the engine used when a run names no engine. `ham models` is unchanged.
- The default rules point the engine to `ham-research fetch <url>` because its own web fetch cannot reach the web, and explain that web requests outside the package proxy and `ham-research` time out. They also explain that `aarch64` sessions cannot run `x86-64` binaries and have no browser, so tests use stand-ins. `ham rules init` replaces an unedited copy of the earlier rules.
- The live check of test-first order now reads the stored conversation if the zip has no recorder file. A test run that sends output to a file counts as no code change. If a conversation read is refused, the record names the refused part and the recorder's verdict stands.
- `PRECHECK_UPSTREAM_TIMEOUT` sets how long the pins check waits for the engine's upstream.
- `scripts/cargo-slot.sh` keeps its lock folder under `HAMH_TOOLS/locks` when `HAMH_TOOLS` is set and under `$TMPDIR/cargo-slots` otherwise. It no longer creates anything under the home folder.

### Fixed

- The worker now delivers runs whose engine left `HEAD` detached or on another branch. It puts `HEAD` back on the run's branch before the end commit and logs that once, so the commit is in the delivered bundle.
- A skills or rules listing larger than 128 KiB no longer stops a run before the engine starts. The worker reads each listing in full and, if it is not the expected list, reports how many bytes it read and whether the listing ended partway through.
- A run discarded just as its session starts no longer stays marked as running with its session left on. A retry that moves an Instances run to the microVM now uses the microVM runtime's own version.
- A start line typed in the chat box now keeps `--skills <dir>` and `--no-skills` in the `New run` form. The `Options` box accepts both words of `--skills <dir>`.
- The run's status line and message updates now reach the last words of a message. The worker sends the message again when it ends at a tool call or the answer to the prompt. A shortened message starts at a line or word boundary.
- `ham watch` now prints each stop by the engine's own guard, and `ham watch --json` includes them as `engineStops`. The goal-loop stop card no longer shows fewer rounds than the stop sentence.
- After `R` resumes a run, the app no longer offers that run to `R` again, and the result panel shows the exit code, including `exit 0`. `ham resume <runId> --dry-run` skips a run the service would refuse and gives the service's reason.
- `PgUp` and `PgDn` keep a retry offer that fits the screen. A shortened message box title ends with an ellipsis, and a question offering two routes of one model names them by ID.
- For a zip-only run that is still working, `ham pr` says it opens no pull request by design. `ham pull --artifact evidence` shows the evidence archive's own SHA-256 and size.
- A run's end detail no longer shows `.;` after a sentence or `?.` or `!.` before the saved-copy sentence. Long detail is cut at a word boundary to make room for the zip notice.
- The `ham-e2e` release-gate driver now reports `failed:needs-container` only when a failed project tier outputs a container error, such as a missing Docker daemon. A different failure, such as a Maven wrapper checksum error, reports `failed:clean-room` even if the engine said no container was available.
- The stranger end-to-end check now ends with `E2E-STRANGER-NOT-RUN` when a scenario cannot run all its legs, matching exit code 3.
- `EVIDENCE.md` names a failed lifecycle-log command that the report did not rerun because a later run of the same suite passed.
- Outside a Git checkout, `scripts/node.sh` mounts the tree that contains it, so a command run from `infra/` can read `../accounts.json`.
- Building the client no longer prints the Zig linker line `ignoring deprecated linker optimization setting` as a warning. `HAMH_NO_DEPRECATION_NOTICES` now also silences the build notice about the old account variable names.
- `scripts/keep_tag.py` skips KMS keys pending deletion and entries whose resources no longer exist. `apply` prints a `SKIPPED` line for each, counts them as `skipped`, and fails only on other errors. A key whose state cannot be read is still tagged as usual.

## [5.58] - 2026-12-07

### Added

- New stage setting `HAMH_VPC_CIDR`: the VPC range of a stage, a private range of /16 to /24, default `10.50.0.0/16`. A second stage in the same account deploys with a range of its own. A deployed stage keeps its range, and the `vpc-cidr` refusal names the setting.
- New local command `ham emptied <older copy> <newer copy> [--base <file>] [--json]` compares two copies of a run's work that `ham pull` downloaded. It lists each file that is empty in the newer copy and was either not empty in the older copy or not there at all, with its size in the older copy when it had one. It reads only the two copies and the base, and asks no stage.
- A run now gets a notice when a command fails with `no space left on device`, even when the session's storage takes writes again right after.

### Changed

- A stage name may no longer be one of the reserved words that begin the names of other parts of the product. Every tool refuses such a name and names the word.
- `./setup.sh --teardown` of one stage keeps the setup runner while another stage of the account still uses it, and ends with `runner=kept`.
- At the end of a run, each write of the git settings gets a bounded time to answer. When a write does not answer, the worker saves the copy of the end at once and reports that the write did not answer.
- When the end of the engine's turn cuts off a copy while the worker is storing it, the worker writes a save line that says the copy ended in its store, and the copy of the end follows with the next number.
- `./setup.sh --status` and `./setup.sh --doctor` name a test setting that the stage runs and does not keep, and an update without that setting deploys so that the setting goes off.
- The writes the worker makes when it sets up a session (`.git/info/exclude` and the starter files of the docs, including their undo) are now checked. A write the session's storage refuses stops the setup with a sentence that names the file, and the file stays as it was.

### Fixed

- Setup no longer misses Ctrl-C while it waits for a command whose output it collects.
- A cancel right after a fresh session that kept the engine process keeps the engine's outcome.
- The notice that a copy is taking long is shown again for a later slow copy after a look that found no change.
- A session that the stage invokes a second time goes on numbering its work copies from where the first invocation stopped.

## [5.57] - 2026-12-06

### Changed

- Each crate's integration tests now build as one test program, `tests/all.rs`, with the test files as its modules. Test commands and nextest filters name these tests by their module path, as `binary(=all) & test(=direct_goal::<test>)`. A few test files that need a process of their own stay programs of their own and keep their names.

## [5.56] - 2026-12-06

### Added

- New start option `--container-signals <signals>` for a direct start or `ham continue`. It wins over `run.container_signals` for that run only, and the terminal app's Options box takes it too. A value that begins with `-` is refused as the next option.
- New setting `run.keep_uploads` sets the default of `--keep-uploads`, which keeps the files `--attach` uploads for a run after the run ends. Such kept files become eligible for expiry 450 days after their upload.

### Changed

- A message whose first word is Stop still ends the goal loop unless the next word makes Stop part of a noun phrase. "Stop words in the index are counted twice" and "Stop signs ..." join the goal. The help for `run.prompt_as_goal` and the user guide list the words. A mark after Stop still ends the loop, as in "Stop?" or "Stop - wrong branch".
- When your message ends the goal loop, the run screen now says `Goal loop: your message N orders a stop, ...` in place of `... begins with Stop, ...`.
- When a run goes on in a new session on a new machine, the goal lists your earlier messages in the order you sent them. A message the earlier session may not have received is marked `handed to an earlier session, not confirmed as delivered`.
- When an Instances run is refused for its container signals, the message now leads with `--container-signals none` and is under 400 characters.
- The exit code 12 row in `ham help` and the user guide now names both cases: a run ended without a delivery, so you can use `ham pull <runId> --snapshot`, or the stage refused the start and no run was made.
- The commit that removes an earlier run's records from a follow-up now lists up to 50 removed paths and gives the total. If there are more, it shows how to list them all with `git show --name-only`.
- A run you stop still shows `you stopped the run`. Its end detail now says whether the engine answered, the harness waited but got no answer, or the harness did not wait for one.
- The repository's name, docs and compatibility checks and the public export now leave out a run's own records under `.ham/` and under the earlier records folder. Other files in those folders still follow the usual rules.
- The publish and export tools now name the extra, missing and changed files when trees do not match. They list up to 50 paths and give the totals. The export now refuses files such as `.DS_Store`, `Thumbs.db` and editor swap files.
- The export check now trims its own Cargo cache after running its gates, with a default limit of 300 GiB. `--target-limit-gib` sets the limit; `0` turns trimming off. The check also ends the programs its gates started, other than containers, before it exits.
- The files `ham` uploads for a start that never gets every file, and so starts no run, now become eligible for expiry 7 days after their upload. If `ham` sends that start again after the stage moved to this release, the stage tags the files an earlier release took for it the same way.

### Fixed

- The run screen shows the goal-loop line for a goal prompt or a continue only after the prompt is written to Cline or OpenCode. A failed write leaves no line, and a message you send with the same words as the continue prompt no longer shows as the loop's continue.
- The review round is skipped after a Stop message only once Cline or OpenCode has answered that message.
- A run the goal loop stops for no progress now ends `stalled`, not `complete`, if it changed no file outside its records; its reason begins `no_progress:`.
- The lifecycle check's quick path now judges only the run's own commits for `LC-4`. Test files deleted before the run no longer fail the check.
- The stall watch now reads the identity helper's one child as the engine when it checks whether the engine is busy.
- After an engine restart, the goal loop reads only the current process's part of the rounds log to tell if a round is open.
- `ham rules edit 00-my-rules.md` now starts from the defaults when the file is missing and prints what it initialized, just as `ham rules edit` does.
- When `ham config migrate` cannot write a file, its message now names the destination file and its folder.
- `./setup.sh --teardown` now deletes a runner stack whose first create rolled back (`ROLLBACK_COMPLETE`) if it has both setup tags and no live resources, as full setup does. Setup's status and doctor name a runner stack left in `REVIEW_IN_PROGRESS` under an older name. For a stage that is not deployed, setup no longer says teardown removes a runner stack that has no bucket.

## [5.55] - 2026-12-05

### Added

- A run you start while the stage is being updated now waits in the stage's queue and starts after the update, in the order it arrived. `ham` says so after `started run <runId>`, the terminal app says so too, and `ham runs` shows `waits for the stage's update`; `ham runs --json` of such a run carries `startWhen` with the time of its start beside `updateWaitSince`.
- New setting `run.wait_for_stage_update`, on by default. Off, a start during an update is refused as before.
- In full setup or `./setup.sh --update`, `--opencode-default-model <id|alias>` sets the stage's default model for OpenCode runs with no model set; Cline's default still comes from `--default-model`. The setup plan shows `OpenCode default model: <id>` and says if the model needs provider data sharing.

### Changed

- A run held with `--start-at` or `--after` whose time comes, or whose run before delivers, during an update now waits for the update instead of starting in the middle of it.
- `./setup.sh --update --wait-for-runs` now says that new runs wait in the stage's queue while it waits.
- While the goal loop runs, a message you send becomes part of the goal: the loop's later prompts quote it under your first prompt, and a later message counts where it differs.
- The run screen shows one goal-loop line for each message you send: that it joined the goal, or that it ended the loop.
- Setting `run.prompt_as_goal = false` keeps the fixed goal text, quotes no message and turns the Stop rule off, so a message whose first word is Stop is an ordinary message. The stage setting `AGENTD_GOAL_MESSAGES` (on by default) turns both rules off for a stage.
- With `default_engine` unset in your config, `ham config get default_engine`, `ham rules` messages that name an engine, and the terminal app's `/engine` panel show the stage's default engine. A rules command asks the stage only when it prints such a message (when it creates `continue.md` or refuses a rule file named `AGENTS.md`), at most once and for up to 5 seconds.
- In the terminal app, a follow-up's run screen lists its own tags first in the name row. Tags it carries from its parent come next, marked `· from parent` as in the note under the Runs table.

### Fixed

- `ham update` no longer waits for your runs that wait to start (with `--start-at`, `--after` or in the stage's queue); it waits only for runs that work.
- A message whose first word is Stop ends the goal loop once Cline or OpenCode has answered it, so the loop does not run again a command you stopped with `/now`; when the review round is on, it still runs once before the run ends.
- `ham watch --json` includes the run's stored reason, if any, in `statusReason`, as the user guide describes for `--json` views.
- When a poll reports a run's stall and end together, `ham watch` retries a failed read before printing, with longer waits between tries and the same limit as its wait for the run to end. The line can then show the stop reason, such as `stalled (provider stopped it; work so far saved)`, instead of `stalled (delivered)`.
- A run started from an earlier run's branch targets `main` if the earlier pull request is already merged, even with a squash merge. A comment on the new pull request says why.
- `ham runs --json` includes `baseSha`, the commit a run started from, even when its pull request targets `main`.

## [5.54] - 2026-12-05

### Added

- `--keep-uploads` keeps the files that `--attach` uploaded for a run in the stage's bucket after the run ends; `ham continue` and the Options box of the New run form take it too.

### Changed

- A file of `--attach` that fits in the request alone but not beside the prompt, the rules and the skills is uploaded instead of refusing the start.
- The files that `--attach` uploads for a run are deleted when the run ends, unless the start used `--keep-uploads`.
- On a stage at this release, `ham resume --all`, `ham resume --dry-run` and the resume count of `R` in the terminal app leave a run that the stage started with uploaded files and say why; the terminal app shows the refusal in place of the retry offer for such a blocked run.

### Fixed

- The no-progress stop of a long round no longer counts the engine's own CPU use as a running command when the engine runs as the user nobody in an `instances` session, or runs its session in a server of its own as OpenCode does.

## [5.53] - 2026-12-05

### Added

- The run list shows the provider's text of a run the model provider stopped: `ham runs` ends its line with `provider detail: <text>`, `ham runs --json` carries it as `providerDetail`, and the note under the Runs table shows it for the selected run.
- The session summary names the run's base as `git.runBaseSha` beside `git.baseSha` when it counts its changed files from the harness's own commit (the DOX starter, or the removal of a follow-up's earlier records).
- `ham runs`, `ham runs --json` (`tagsFromParent`) and the note line under the Runs table show the tags a follow-up carries from its parent apart from its own.
- The Goal-loop rounds table in EVIDENCE.md and `goalRounds` in the run summary say how many files each round changed; the table says `not measured` when the worker did not count it.
- `./setup.sh --default-engine <cline|opencode>` sets the engine a stage's runs use when the user names none. `--update` keeps it, and `--default-engine off` removes it.
- `ham runs --json` carries `baseRef`, the branch a run started from when its start named one with `--base`.
- `run.pr_into_base` (on by default) chooses where the pull request of a run started from another branch than main points: on, that branch; off, main.

### Changed

- A run the model provider stopped before the engine finished now reads `stalled (provider stopped it; work so far saved)` in `ham runs`, the status line and the card of `ham watch` and the card of `ham pull`, and `stalled (by provider)` in the terminal app, in place of `stalled (delivered)`; its zip, pull request and saved copies stay.
- When OpenCode ends its answer because the provider's content filter blocked the response, the run now moves to the next model of the same vendor as a Cline run does, or ends stalled on the provider; before, it ended as the model's own refusal.
- The commit that takes an earlier run's records out of a follow-up now says in its message that scripts a run kept there go too, and how to list every file it removed.
- `ham` starts a run on the stage's default engine when neither `--engine` nor `default_engine` names one. `ham models --server` names the stage's default engine, and the terminal app's New run form opens on it.
- The pull request of a run started from another branch than main (`--base harness/<runId>`, a release branch) now targets that branch, so it lists only the run's own commits. When that branch is gone or no longer holds the commit the run started from, the pull request targets main and a comment says why.

### Fixed

- Clean-checkout test reports no longer fail a test that commits in a new repository with “Author identity unknown”: the report's commands get the same global git identity as the engine's session, and a repository's own identity still comes first.

## [5.52] - 2026-12-04

### Added

- `./setup.sh --default-model <id|alias>` sets the model that a stage's runs on the default engine, Cline, use when the user picks none. `--update` keeps it, `--default-model off` removes it, and the setup plan says when the model needs provider data sharing.
- `--attach` takes a file larger than one request: `ham` uploads it to the run's input before the run starts, up to 5 GiB per file, and the run gets it read-only with the other attached files, checked by its SHA-256.

### Changed

- The user guide lists the AWS variables that repository commands see in a session, and the fewer variables the clean-checkout test report gives its commands.
- The Limits table and the README give the processors, memory and disks of both kinds of session.
- A repository name the stage refuses is now answered with the `./setup.sh --update --repo-name` command that allows it, with the stage's own names kept in the list.
- The default rules say that the session's clock reads UTC and to use a zone the user's rules name, and `ham rules init` replaces an unedited copy of the earlier default. The Limits table gives the install route for a `uv.lock` that names PyPI's file host, and says that the session has only Python 3.12.
- The help of `run.remove_earlier_records` and the guide say that a follow-up's records commit also removes scripts that earlier runs kept under `.ham/lifecycle` and `.ham/research`.
- `ham` starts a run on the stage's default model when no `--model`, `HAMH_MODEL` or `default_model` is set and the run is on Cline; a run on another engine keeps its own default. `ham models --server`, the terminal app's New run form and its follow-ups show and use it the same way.
- A file of `--attach` that does not fit in the request with the files before it is now uploaded instead of refused. A retry or a resume of such a run is refused with a sentence that says to start a new run, or `ham continue`, with the same `--attach`.

### Fixed

- The engine's home now holds the run's agent identity as its global git identity, so `git config --global user.name` in the engine's shell answers “ham agent”; a repository with its own identity, such as a test fixture, keeps its own.
- The lifecycle self-check's build-and-test check (LC-5) now judges the last test run: a logged run of the self-check or the scanner kit no longer makes it fail or hides a red test run before it.
- A run's summary no longer reports the last log entry as red when that entry is the self-check, the scanner kit, or a check run at the base commit and noted `(at BASE)`; the fact under the outcome now reads "The last test run in the run log is red: ...".
- On the default (`auto`) lifecycle flow, a run that takes the eight steps is asked for one cycle sentence at the end, not two: the quick path's sentence now says it is for the quick path only.
- The lifecycle rules now give `git worktree add --detach "$(mktemp -d)/base" <base>` for a clean base-commit worktree and say to use it as written, so in a run the worktree lands in the session's temp folder, where git does not refuse it.

## [5.51] - 2026-12-04

### Added

- When the model provider's content filter blocks a response, a run moves to the next model of the same vendor, for example from Claude Opus 5.5 to Claude Sonnet 5.5, and sends nothing more to the blocked model for the rest of that session, also in the review round or after your answer to a question. When no other model of that vendor can take the session, the run stops on the provider and asks you what to do when it can. The setting `run.content_filter_switch` turns this off.
- `ham watch <runId> --once` reads a run once, prints one line (with `--json` the run's state, the time and number of its newest saved copy and each agent's turns), downloads nothing and returns with the exit code of the run's state.
- `ham watch <runId> --no-download` follows a run to its end without downloading the zip and returns the run's exit code.
- A start and `ham continue` take `--no-follow`: they print the start line and return at once with the exit code of the run's state.
- `ham say <runId> <text> --next` sends the text to a working run as a message for after its current turn, and `--now` sends it as an interrupt of the turn; without a switch `ham say` still only answers an open question, and when none is open it names the switches the run's session takes.
- `ham rules show` takes `--skills <dir>`, `--no-skills` and `--no-rules`, and shows what a run started with the same options would send.
- `EVIDENCE.md` has a section `Goal-loop rounds` that lists each round of the goal loop with its start and end times, how it ended and its model calls, including the rounds the goal plugin started by itself; `summary.json` keeps the same list as `goalRounds`.

### Changed

- A run that the model provider stopped ends `stalled` instead of `complete`, and `ham watch` exits with 16 for it. Its pull request title begins `ham: [provider error]`, and its description says the work is not finished and quotes the provider's text.
- `ham runs` ends the line of a paused, stalled or blocked run with why it stopped, and the Runs screen's note says why the selected blocked run is blocked.
- A blocked run now carries `statusReason` and `resumeMode` in `ham runs --json`.
- The default review prompt asks a review that changes code or tests to update, or mark as superseded, each statement in the records under `.ham` that names a final commit, a test count or a result; the run log only gets new rows.
- The default review prompt asks for one changed line of the tested code when a change holds no non-test code file, and for the note `(at BASE)` on the runs it logs outside the work tree.
- The default review prompt says that a test of text in a data file or a document checks only what holds for every valid file and must pass the edits the repository documents for that file.
- `ham rules init` replaces an unedited copy of the earlier default review file with the new one.
- A run that delivers to a repository tells Cline which branch the delivery pushes and that the delivery is no `NOT DONE` item; a follow-up is also told where its pull request goes.
- A plain `ham say <runId> <text>` stays an answer to an open question: a message to a working run needs `--next` or `--now`.
- `ham resume` refuses `--compute` and says that a resume keeps the compute, model and settings of the run it resumes; `ham continue <runId> --compute instances` starts a follow-up run on the other kind of compute. The advice after a nearly full session storage names that command.
- The stop detail of a goal-loop stall, except `round-no-progress`, names its rule in a sentence of its own, such as `Rule: blocked-twice.`.
- `EVIDENCE.md` quotes the whole prompt the run received, up to about 256 KiB, instead of its first 8,000 characters.
- A longer prompt's quote in `EVIDENCE.md` ends with a line that says how many of its characters it holds and that `ham watch <runId>` shows the whole prompt.
- The pull request of a run started from a branch other than `main` names that branch and its commit, says it also lists that branch's commits, and points to `ham continue <runId>` for a pull request stacked on an earlier run's.
- A follow-up's pull request names the commit that took the earlier request's records out, and `EVIDENCE.md` gets a `Measured from` row when the session summary counts its changed files from a commit other than Base.

### Fixed

- The step list of the clean-checkout test report keeps each step's exit code and counts when its command is long; the command is cut and ends with `...`.
- The review round's line in `EVIDENCE.md` labels its input count as not cached and names its cache reads and writes, and the review record in `evidence/direct.json` holds them.
- `ham status`, `ham logs`, `ham stop`, `ham login`, `ham start` and `ham run` alone say they are no command and name the commands you likely want, in place of a message about a missing run target; `ham help <word>` names the same commands.
- `ham pr` of a blocked or cleared run that started from another run names that run and where its work is.
- `EVIDENCE.md` says that the harness committed what Cline left only when the run summary says the end of the session made a commit; a zip without a readable run summary names no commit.
- The evidence zip's `EVIDENCE.md` lists only what that zip holds and names the source zip for `src/` and `repo.bundle`; both files name the session summary only when the run has one.
- The stop detail of a `blocked-twice` stall quotes Cline's whole `BLOCKED:` line when it fits; a longer line is cut at a word with an ellipsis, and the detail says that Cline's last message in `EVIDENCE.md` holds the whole line.
- A pull request title no longer comes from a first line that is exactly a sentence that bans the docs, such as `Write no AGENTS.md docs.`: the next line names the work.
- A pull request and `EVIDENCE.md` of a delivery of the files the service read back after a lost session say so (`files read back`) instead of calling them the last snapshot.
- A run no longer loses a file that the harness left out of its commit when the session that left it out hands the run over and its summary is not stored: the next session does not start, and the run is started again or ends with the earlier session's work, whose copy holds the file.

## [5.50] - 2026-12-04

### Changed

- The earlier command name, its variable names and its config folder keep working until version 6.00.

### Fixed

- A run no longer ends blocked when files that the engine never added to git, such as records the project's tests write, hold values that the delivery refuses. The harness leaves those files out of its end commit, also when the session stops on its time limit or hands the run over to a new session, and keeps them in the run's copy of its end (`ham pull <runId> --snapshot`); the card names how many were left out and the first one.

## [5.49] - 2026-12-04

### Added

- `EVIDENCE.md` has a row with the backend version the stage reported when the run started, and `evidence/direct.json` holds it as `backendVersion`.
- `summary.json` sums the time of the tries that the engine's own request timeout ended in `timing.timedOutS`.
- `--read cc:<name>[@<branch>]` gives a run, or a follow-up with `ham continue`, read-only copies of other allowed CodeCommit repositories of the stage beside its own repository; the copies are listed for the coding agent, are never delivered, and do not count toward the request size.
- A run can wait in the stage and start by itself: `--start-at <time>` starts it at that time and `--after <runId>` starts it when that run of yours has delivered, with no call from your machine at start time.
- `ham runs` shows what a waiting run waits for, and says `did not start` for a run that ended before it started; `ham cancel` ends a waiting run before it starts.
- A container signal can now say `<files> runs <command>` to match a command word in a file, as in `ci/test.sh runs podman`.

### Changed

- After the engine's own request timeout, the try's detail says that the limit is the engine's and that the provider returned no error, and quotes the limit's value when the engine's text names one; for Cline, whose text names none, it gives a measurement of another request whose stream sent nothing, which ended after about 360 seconds.
- When a container signal refuses an Instances run, the message now shows the line of the file that matched.

### Fixed

- When two setups follow the same update build and end within seconds of each other, the last one to end now removes the runner stack, also after a build that failed before the deploy. The warning that the runner is not removed now appears only while another setup still uses the runner.
- The pull request's line about the review round no longer says that files the work turn left uncommitted are among the changed paths; when the harness committed what the tree still held at the end of the session, the line says that the delivered head includes that commit.
- When a command of the clean-checkout test report is stopped because the report's shared time ran out, the report says so, and `EVIDENCE.md` names the stage variable that sets that time, in place of the limit for one command, also when the command was still building.
- On OpenCode, the memory guard no longer ends OpenCode's own server: it ends the command below it that holds the most memory, the session goes on, and the notice names that command.
- The no-progress window of the stall rule starts again with each resume after a provider failure, so the time of a try that a provider timeout ended no longer carries over to the next try and the run can move to the next route.
- A stop by the stall rule says "only the records changed" in place of "no file changed" when the only files written were the lifecycle records, such as `.ham/lifecycle/GOAL.md`.
- The run screen's card for the stall rule says that no file outside the lifecycle records changed.
- The built-in container signal for `.ham/test-command` now looks for `docker` or `docker-compose` used as a command, so a test file whose name contains "docker" no longer refuses an Instances run.
- On Instances compute, a message that interrupts a running prompt no longer ends the engine or OpenCode's server: the cancelled turn's commands are stopped and the session goes on.

## [5.48] - 2026-12-03

### Added

- The setting `run.idle_timeout_retries` (0 to 6, default 1) sets how many times a run tries again on the chosen route after the engine's idle timeout before it moves to the next route; with `0` a run moves to the next route at the first idle timeout.

### Changed

- After the engine's own idle timeout, a run tries once more on the model route you chose and then moves to the next route (the same model's other route first), instead of trying four times; every other failure keeps its retries, and so does a run with only one route.
- A try that the engine's own idle limit ended now says so in its detail and its progress line, with how many seconds the engine sent nothing before it and how long the try ran; a run that ends on that failure says the same.
- `ham resume --dry-run` now names the pull request and the zip each run already delivered before it says it would start a follow-up run; when that cannot be read, it says so and names `ham pr` and `ham pull`.
- `EVIDENCE.md` now says in "What the harness did" how many copies of the work a session could not save, when they failed, why the last one failed and how many were stored.
- `ham runs --json` now carries each run's `model`, `lastActivity` and `outcome` when the run list has them.
- The JSON start line of a run now carries `baseRef`, `compute` and `maxRunS` when the run was started with them.

### Fixed

- The pull request of a run that switched route or model names the chosen model and the model the run ended on, and says which attempts ran on which model and which failure the last switch followed.
- `ham runs`, `ham watch` and `ham pull` now show a paused or stalled run that delivered its work as `delivered`, not `delivering`; `ham runs --json` and `ham watch --json` write the same word.
- The lifecycle self-check script reads the repository's history line by line, so it needs far less memory on a history with large data files; its verdicts are unchanged.
- When a tool reports that no space is left, or a copy of the work fails for want of room, the run now also checks the disk that holds the temp folder and the copies, and says so when that disk refuses a write (once until it takes one again) or runs low (once each time it drops below the mark).
- `ham pr` for a repository run that opened no pull request now says that none was opened, how the run ended and why; only `--s3-only` runs read "no PR by design".
- A pull request title no longer keeps the Markdown heading marks of the prompt's first line.

## [5.47] - 2026-12-03

### Added

- The flag `--stall-window-minutes <minutes>` sets the window of the stall rule for one run, from 1 to 240 minutes, and wins over `run.stall_window_minutes`. A new run, `ham continue` and the Options box of the New run screen take it.
- `--attach` now sends files that are not text, such as a data file a run's tests need from a host the run cannot reach; the run gets the file's own bytes, and when the stage is too old for such a file, ham says to attach text files only or update the stage.
- `ham ... --test-command <file>` sends a file of your own, in the form of `.ham/test-command`, with one run; the clean-checkout test report runs its commands in place of the repository's `.ham/test-command` and every other source for that run.

### Changed

- When the test report finds no test command, or does not run a project's tests, its reason says that a file sent with `--test-command` can name the commands, beside the repository's `.ham/test-command`.
- A test command the report cannot read is listed as `NOT RUN` with what the reader or the shell found, for example `could not read the command: a single quote is never closed`.
- A shell line of the test commands whose syntax check cannot be made (the shell does not start, gives no answer or takes over 10 s) is listed as `NOT RUN` with that cause, and no longer runs unchecked.
- Each command's line in the clean-checkout test report of EVIDENCE.md now names the tests it skipped when there are any.
- When the harness commits the DOX starter before the first prompt, its note on how the run delivers now names that commit, the head your repository had and the files the starter wrote, so Cline checks its changes against your repository and takes the files out when your rules forbid them.
- A pull request of a run that began with the DOX starter says that the harness committed it on top of your repository's head and names both commits.
- When the review round changes files after Cline's work turn, the pull request now says so below its label and names the paths outside `.ham/` in which the delivered head differs from the head the round began at; `EVIDENCE.md` and `summary.json` (`deliveredChangedPathCount`, `deliveredChangedPaths`) carry the same count and the first twelve paths.
- The README and the user guide now explain the review round's time box of about 15 minutes: it is text in the review prompt, the harness does not end the round after it, and `ham rules edit review` changes it.

### Fixed

- After the review round, the pull request description and `EVIDENCE.md` quote Cline's message from before the round as well as its answer to the round, and `summary.json` keeps both.
- The clean-checkout test report no longer runs pytest when the project's files list packages that the report does not install; it says that the tests were not run and why. Packages that the worker's Python already carries (pytest and the packages pytest needs) count as installed.
- When pytest stops while collecting the tests, the test report says so with the number of errors and no longer counts them as failed tests.
- The test report adds the tests of pytest commands that each name their own test files, so two such commands that passed 2 and 24 tests read 26 of 26.
- The clean-checkout test report runs a `.ham/test-command` line that holds quotes inside a command substitution `$( )` through the shell, so such a `setup:` line no longer stops the test commands after it.
- When more than one test command ran and at least one failed, the report's sentence says how many failed and gives the counts of the first failing command alone, not counts of other commands.
- The clean-checkout test report reads the counts of a pytest summary that also counts passed subtests (`4 passed, 2 subtests passed`), so the pass claim appears when every command passes.
- When several test commands pass and only some print counts the report can read, the clean-checkout test report's sentence now gives the counts it read and names the first command whose counts it could not read, in EVIDENCE.md, `ham pull`, the delivery card and the pull request comment.
- A test command line that runs Python's unittest runner more than once now counts the tests of every run in the clean-checkout test report, not only those of the last run.
- A starter file that Cline puts back as it was is no longer counted as a changed file of the run.
- A run whose lost session's storage was nearly full no longer starts new sessions that fill up the same way. It ends after that session, and its notice says how full the storage was and that a new run with `--compute instances`, where the stage has such machines, keeps the workspace folder on the machine's own disk.
- At the end of a run the session compares the files with its commit by content, so an edit that git's index did not show (one that kept the file's size and time, or a file marked as unchanged) is committed too, in a commit of its own that names the files.

## [5.46] - 2026-12-02

### Added

- The New run form can ask a helper model for a clearer wording of your prompt before a run starts. Enter sends your text, `s` sends the suggestion. A suggestion longer than the panel scrolls, and `s` sends it only once you have seen its end. When the window is too short to show the suggestion, the keys line says to make the window taller. Turn it off with `run.prompt_help`. A stage in `us-east-1` serves it by default; a stage in `us-west-2` runs with the helper off and shows no suggestion.
- For the person who runs a stage: a stage in `us-east-1` serves prompt help by default after an update. `HAMH_UTILITY_PURPOSES=run-name,run-tags` switches it off for a stage. `HAMH_UTILITY_PURPOSES=run-name` switches tags and prompt help off; `HAMH_UTILITY_PURPOSES=run-name,prompt-help` switches only the tags off. A stage that keeps an earlier purpose list gets prompt help with one update with `HAMH_UTILITY_PURPOSES=default`.
- When the session machine runs low on memory, a memory guard ends the engine's command that holds the most memory, if it holds more than the engine itself, and the run goes on.
- The run screen and `ham watch` say when the guard ends a command.
- The settings `run.memory_guard`, `run.memory_guard_floor_mib` and `run.memory_guard_every_ms` switch the guard off and set its floor and its interval.

### Changed

- `ham rules edit` of a missing default file prints the lines of the init it runs (`created`, `kept`, `updated`), so you see when an unedited earlier default is brought up to date.
- The `run names:` line of the setup plan now also says whether your Region gets prompt help, and it follows the purpose list a stage sets.

### Fixed

- A run's flow shows `quick` or `full` when commits made after its work commit, such as repairs of the review round, carry no Flow line. The newest commit of the run that carries the line counts, and a commit from before the run never counts.
- A run that ends as lost delivers the last saved copy of its work, which can come from the middle of an edit. The run card and `EVIDENCE.md` in the zip now say how many files of that copy differ from the engine's last commit and name them, the first ones when there are many.
- When `ham rules init` cannot write the new text of an unedited earlier default, its error names the file itself (`review.md`, `00-my-rules.md` or a pack file) and the folder. It named a hidden temporary file before.
- When a run goes on from the files read back from the storage of a session that went silent or ended without a result, `ham` now says that files of that session's last seconds can be missing.

## [5.45] - 2026-12-01

### Added

- Your first prompt is now the goal the engine works toward in the goal loop, on Cline and on OpenCode. A prompt over about 1,450 bytes is named in the goal and not repeated. Your prompt still reaches the engine as typed, and a message to a working run leaves the goal as it is.
- Set `run.prompt_as_goal` off with `ham config set run.prompt_as_goal off`, `/config` or the Settings screen row "Prompt as goal" to give the engine the fixed goal sentence of earlier versions. The setting is on by default and takes effect with the next run. A stage that predates the setting refuses a run that turns it off, in one sentence.
- The lifecycle texts that `ham rules init` installs ask the engine for its own estimate before the work: on a task that takes the eight steps it writes `Estimate: <N> cycles.` on its goal card. A cycle is one change followed by a full test run.
- The texts ask each message that ends a prompt to say what the work took: "Estimate <N> cycles; the work took <M>." on the eight steps and "The work took <M> cycles." on the quick path. A run of the eight steps says its estimate in its message only when it wrote a goal card.
- The harness reads nothing of the estimate and ends no run at a number.
- For the person who runs a stage: the stage variable `AGENTD_GOAL_ESTIMATE_ASK` is off by default. On, the goal of a run whose first prompt is the goal ends with one sentence that asks for a forecast before the first edit.

### Changed

- The goal loop's first line on the run screen reads "Goal loop on: your prompt is the goal, and the engine checks it after each round." On OpenCode it reads "Goal loop on: your prompt is the goal, and the harness asks OpenCode whether it is met after each round."
- The default review prompt now asks for one revert and one focused test at a time in a scratch copy of the work, never a script over the files. The engine sets the time limit of each try from its own timing of the test on the unchanged work. A run's rules can add their closing line to the review's last message. `ham rules init` replaces a `review.md` that still holds an earlier default, so the next setup or update brings it up to date and says `updated`. A `review.md` you edited is kept.

## [5.44] - 2026-12-01

### Fixed

- `./setup.sh --teardown` removes a runner stack that an interrupted setup left empty. Before, it kept the stack and said there was nothing to tear down. `--status` and `--doctor` no longer promise a deploy for a left stack whose name is none of the stage's stacks.
- `./setup.sh --teardown` reads once more what a stack left by an interrupted deploy holds right before it deletes it. A stack that holds a resource by then is left as it is: teardown stops and empties nothing of it, names it as left and ends with exit 8.
- The prompt that restarts an OpenCode run after a lost session names OpenCode. The prompt and the notes of a fresh session inside a run name the engine that runs as well.

## [5.43] - 2026-12-01

### Added

- The session program's log has a line for the first read of a cancel with what the run was held for, a line for the start of each round the engine begins by itself, and a line for the end of every round, the last two with the engine's own time.

### Fixed

- `./setup.sh --full` on a deployed stage, and `./setup.sh --update` that installs a client an earlier update downloaded, no longer end with exit 8 when the runner stack names no bucket. They name the stack by its state, delete one whose first create rolled back and that carries setup's two tags, and leave any other untouched.
- `./setup.sh --status` no longer prints RETAINED and ends with exit 8 after a later `./setup.sh --full` on the deployed stage removed the runner.
- `./setup.sh --full --dry-run` on a deployed stage no longer removes a runner that an earlier setup left. It says what a run without `--dry-run` removes and changes nothing in the account.
- `./setup.sh --status` keeps its RETAINED line and exit 8 after `./setup.sh --update` or `./setup.sh --full` while the runner stack or the bucket that the receipt names still stands. Setup no longer clears that word when a run begins. Each run judges it at its end, and a run that fails leaves it as it was.
- `./setup.sh --dry-run` starts no `ham` command. Its config step reads the settings file itself.

## [5.42] - 2026-11-30

### Changed

- Setup writes a line to the run's log when it keeps the deploy lock because the run ended while the build of the stage was starting. After a closed terminal it also shows the line while the terminal is there.

### Fixed

- `./setup.sh --full` on a deployed stage, and `./setup.sh --update` that installs a client an earlier update downloaded, no longer end with exit 8 when an interrupted deploy left the runner stack empty. They name the stack and remove nothing, and `--status` and `--doctor` no longer call such a stack an installed runner.
- `./setup.sh --status`, `--doctor`, `--full` and `--update` no longer wait for or stop at a stage stack that an interrupted deploy left empty. The next deploy makes it, and `./setup.sh --teardown` removes it.

## [5.41] - 2026-11-30

### Fixed

- A cancel right after a run's session was replaced now stops the engine when it is still at work.

## [5.40] - 2026-11-29

### Fixed

- `./setup.sh` gives the deploy lock back when its terminal is closed.
- `./setup.sh` no longer waits 30 minutes for a stack that an interrupted deploy left empty; it makes the stack.

## [5.39] - 2026-11-29

### Changed

- The user guide says that a later write to a file that was being written when a session's storage refused writes can fail once more, and to run the command again and look at that file.
- The worker's log line for a session storage that takes writes again says what its seconds count: they run to the worker's next own write, so the refusal can have ended earlier.

### Fixed

- `ham cancel` that arrives after Cline has ended its work keeps Cline's outcome. Before, the run could read "Cline stopped: you stopped the run" in the first seconds after Cline's first answer and right after the review round.
- A run whose time limit passes right after Cline's last answer keeps "Cline reported done".

## [5.38] - 2026-11-28

### Fixed

- `./setup.sh` gives the deploy lock back when you press Ctrl-C more than once while it stops. Before, a second press could leave the lock behind, and the stage started no run for up to 30 minutes.

## [5.37] - 2026-11-28

### Fixed

- A run whose last step met a temporary service error asks once more and then delivers its work; before, it ended without a delivery, with the work only in its saved copy.
- A later session of a run still gets the messages you sent earlier when one read of their record fails for a moment.
- `ham cancel` that arrives right after the engine's first answer, while the engine already works on by itself, ends the run as your stop, and the engine is told to stop. Before, the run could show the outcome of that answer.

## [5.36] - 2026-11-27

### Added

- `ham runs --json` carries `engine` for a run that is not on Cline.

### Changed

- The message for a working run that has no saved copy yet says to ask again when the run has changed a file or made a commit. The help of `run.copy_every_seconds` and `run.copy_every_minutes` says the same of the copy after a tool call.

### Fixed

- A run on OpenCode that you open from the Runs list or with `ham watch` is named by its engine before its session starts: in the message box, in the previews of cancel, finish and a new session, and in the retry confirmation of a blocked run. Before, these said Cline or "the engine".
- A run that reaches its time limit while the engine still works by itself, also just as a message of yours is taken up, ends as stopped by its time limit; the engine is told to stop, and a run of several sessions goes on in its next session. Before, it could rarely show the outcome of the last answered prompt and end there.
- After a session is stopped from outside, a temporary storage error while its files are compared with the last saved copy no longer makes the run go on without the newest files. The read is tried again up to three times.
- `./setup.sh` gives the deploy lock back when you stop it with Ctrl-C while it starts the build that prints the CDK bootstrap template, and no longer says that a build may have started.
- The Runs screen and the tag explorer keep showing why the older runs could not be loaded until they load, also behind the note that tells you to press `r`.
- The Runs screen no longer says `no runs yet` or shows the mascot's picture while the older runs could not be loaded.

## [5.35] - 2026-11-27

### Fixed

- The follow-up draft, the follow-up and retry confirmations and two messages about rule files name the engine of the run, or the engine your `default_engine` setting selects. A run you start in the app is named by its engine before its session starts. Before, these said Cline on a run on OpenCode.

## [5.34] - 2026-11-27

### Changed

- `ham watch` without a run id and `ham update` respond faster on stages with many runs.

### Fixed

- The note that tells you to press `r` on the Runs screen and in the tag explorer changes to the still-loading note when the older runs start loading.
- A commit that changes no file is saved within one copy interval. Before, it was saved with the next file change or at the end of the run.
- Questions about a stopped run, their notices and `ham watch` name the engine the run is on. A run on OpenCode whose session disk is full is asked about OpenCode. The refusal of an empty or too long answer and the previews of cancel, finish and a new session name it too.
- `ham cancel` ends the run as your stop when it arrives while the engine is still working by itself after a message. Before, the run could show the outcome of the last answered prompt.
- A temporary storage error while a run's request or repository bundle is read no longer stops the run from starting. The read is tried again up to three times, and a run that still cannot start says how often it was tried.

## [5.33] - 2026-11-26

### Changed

- Where it is cheaper, the session program makes the pack it keeps of a run's commits from the copy it has just saved, which takes a fraction of the time after many commits that git has not packed.
- The Runs screen shows the newest runs after the first answer and loads the older runs behind them. The table's title reads `runs · loading older runs` meanwhile. `R` and the tag explorer's `d` wait for the whole list.

## [5.32] - 2026-11-25

### Changed

- `HAMH_TEST_STORAGE_REFUSAL=on` is now a setting of a test stage that `./setup.sh --update` passes on; `HAMH_TEST_STORAGE_REFUSAL=off ./setup.sh --update` takes it off.

## [5.31] - 2026-11-24

### Fixed

- A slow download of the zig toolchain no longer holds a setup or an update for minutes: the build takes it from another source of the same archive.
- A read of a stopped session's storage that runs out of time is now always reported as not finished within its time limit. Before, `ham` sometimes said that the storage could not be read back whole.

## [5.30] - 2026-11-24

### Changed

- Saves of a run's work get back to their usual pace sooner after many commits in a row.

## [5.29] - 2026-11-24

### Changed

- The worker's log line for a copy that is taking long states how long the look has taken, the limit that applied, the set limit and how long the last stored copy took. It named only the set limit before.

### Fixed

- The worker asks the storage under the work tree whether it still answers every 20 seconds from the start of a copy of the work, so a copy that hangs is reported as not saved sooner when earlier copies took long. The copy made when a session is asked to end says it is taking long by the same rule as any other copy.
- The worker now writes its save line for each attempt to save the copy of the work at the end of a session, stored or failed, as it does for its other saves. The line names it as the final copy.

## [5.28] - 2026-11-23

### Changed

- A storage notice of a later session that had saved no copy of its own names the copy the session started from. `ham pull <runId> --before-refusal <notice id>` downloads it.
- A save of the run's work no longer reads every commit the run made from the session's storage again: the worker packs them once on its own disk. The worker logs one line for each save that stored a copy or failed.

### Fixed

- The delivered zip no longer depends on the time zone of the machine that builds it. Every entry shows the head commit time in UTC.

## [5.27] - 2026-11-22

### Added

- `ham watch --json` carries the notices that a session's storage refused a write in the new member `storageNotices`.

### Changed

- The record of a storage notice says when the refused write was the marker of a session's start.

## [5.26] - 2026-11-21

### Added

- A run says when its session's storage refuses writes while its files leave room. The notice gives the size of the files and what such a refusal has meant on this storage, and comes once per stretch of refusals. The run goes on.
- `ham pull <runId> --before-refusal <notice id>` downloads the last copy saved before ham first saw the refusal. `ham pull <runId> --snapshot` downloads the newest copy.
- The card of a run that ended has `Storage` rows when the run saw a refusal.
- A stage of an account entry with the role `test` that is deployed with `HAMH_TEST_STORAGE_REFUSAL=on` answers one test write of a session with a refusal, so that the notice can be tested. A stage of any other entry ignores the switch.
- A run prints two lines at the start of a session on the microVM when its workspace folder holds more than 200 MiB. The first gives the folder's size and the sizes at which the measurements saw refused writes on this storage. The second names `--compute instances` for a new run. The run goes on.
- `ham watch --json` carries the worker's disk notices in the new member `diskNotices`.

### Fixed

- `ham watch` prints the worker's disk notices, such as the notice that the workspace folder is nearly full. It printed none of them before. The run screen shows each notice without the words “Notice from the run”.
- A long run no longer leaves one ended process entry in its session for every commit.
- A run no longer ends as "not what the run started with" when the session storage refused the worker's write of the git settings at the end of the run. The worker repeats the write.

## [5.25] - 2026-11-20

### Added

- The terminal app shows a notice beside the version tag when a newer release is available. A click opens the repository's page in the browser, and the app stays open.
- `ui.update_notice`, on by default, sets whether the terminal app looks for a newer release. `ham config set ui.update_notice off` switches the look off.
- A follow-up of a run that reported done starts without that run's lifecycle records. Before the first prompt the harness takes the goal card, the run log, the red records and the research notes that runs wrote under `.ham` out of the work tree in a commit of its own. They stay in the history and in the earlier run's zip.
- `run.remove_earlier_records`, on by default, sets whether such a follow-up starts without the earlier records. `ham config set run.remove_earlier_records off` leaves them in place. The setting is sent with a follow-up only.
- The start request has the optional member `removeEarlierRecords`. The service writes `true` for a follow-up of a run that reported done, and a request without the member behaves as before. The protocol version is 1.64.0.

### Changed

- A saved copy of a run's work holds what the run changed since it started, not the repository's history. A later session of a run, a delivery from a saved copy and a download read the repository the run started from first.
- `ham pull <runId> --snapshot` keeps such a copy as two files, the copy and the repository the run started from, and prints the git command that puts them together. The command puts the copy on a branch of its own, `ham-snapshot`.
- A `ham` of an earlier release is told to run `ham update` when it asks for such a copy. The work stays saved.
- A stage that has saved such copies cannot go back to an earlier release and still restore or deliver from them.
- A deploy changes the delivery stack before the runtimes stack.
- The worker sends a copy to the store as a stream and hashes it once, so storing a copy no longer holds up the worker's other work.
- A request that stores or fetches a copy is given up when nothing moved for 30 seconds and is sent again. The last copy of a session keeps its two minutes: a request that still moves is no longer cut off after 30 seconds.
- Making copies takes less processor time. The worker's private git repositories pack with one thread and clean up only after they have grown.
- The worker reads the work tree once before the engine starts. The first copy of a session no longer reads every file in front of a tool call.
- A follow-up of a run that did not report done, and `ham resume`, keep the earlier records. So does a follow-up when the service cannot read how the earlier run ended.
- A file under `.ham/lifecycle` or `.ham/research` that you committed yourself stays, also when the engine changed, renamed or moved it. So do the records in a folder that `.ham/records` names.
- A follow-up of a run that reported done no longer takes its test command for the clean-checkout report from the earlier run's log. `.ham/test-command` names a command for every run.
- Messages that ask for an update name `ham update`.
- The publish tool refuses a public release that does not carry the tag `v` and the version of the tree.

### Fixed

- The detail of a finished run reads as sentences. A period is no longer followed by a semicolon. After a sentence, the words about the pull request and the test report begin with a capital letter, for example `No pull request: Cline left the repository unchanged`. The reason of a blocked run joins its findings the same way.
- A copy no longer fails on a lock file that an earlier copy left behind.
- A run that rewrites a large file between tool calls no longer fills the worker's disk with old versions of it.
- Stopping a copy also stops the helper processes that git started for it.

## [5.24] - 2026-11-17

### Added

- GPT-6.2 Sol and GPT-6.2 Astra are selectable for both engines, Cline and OpenCode. On Cline both reason at xhigh effort by default.
- On a short terminal the Model box of the New run screen shows the models around the picked one, and its title says which rows show.
- When a stage refuses a model that this `ham` lists, `ham` names the backend's version and says to run `ham update` or to pick a model that `ham models --server` lists.
- `ham models --server` adds a note when the stage holds another short name for a model than this `ham`.

### Changed

- `sol` and `astra` now select GPT-6.2 Sol and GPT-6.2 Astra. GPT-6.1 Sol and GPT-6 Astra are `sol-6.1` and `astra-6` and stay selectable by their full ids. A default saved with `ham config set default_model` holds a full id and keeps its model. The default model stays Claude Sonnet 5.5.
- `ham models` prints a note for GPT-6.1 Sol and for GPT-6 Astra that says which name selects them.
- When a model route fails, a run on an OpenAI model tries at most four other OpenAI routes and then routes of other providers.
- The cost of a run on GPT-6.2 Sol or GPT-6.2 Astra reads `unknown`: Amazon Bedrock has published no price for them.

### Fixed

- Cline runs on GPT-6 Astra and GPT-6.1 Sol now shorten a long conversation before Bedrock's input limit.

## [5.23] - 2026-11-17

### Added

- When a session of a run is stopped from outside or stops answering, the service reads that session's own storage back before the next session starts. The next session starts from those files when the service's checks leave no doubt. Otherwise it starts from the last saved copy.
- `ham pull <runId> --read-back <n>` downloads the files the service read back from session n, whether the run went on from them or not. `/pull --read-back <n>` does the same for the run on screen.
- `ham pull <runId> --snapshot` downloads the files read back while they are the copy the run goes on from.
- The notice of a lost session says which copy the next session starts from. When files were read back and not used, it says why and names the command that downloads them.
- A run that ends on a lost session delivers the files read back when the service chose them.
- A run that ends blocked while its newest copy is files read back names that copy and its command.
- `run.recover_after_stop`, on by default, sets whether the service reads a stopped session's storage back. `ham config set run.recover_after_stop off` switches the read and the early end of the wait off. A stage of an older release refuses a start with it off, and `ham` names the key.
- `ham cancel <runId> --discard` stops a run now and delivers nothing. Saved copies stay available through `ham pull <runId> --snapshot`.
- `ham cancel` says at once that the cancel is recorded and what follows, and names `ham pull <runId> --snapshot`. `ham watch` prints one line, the run screen shows the same line in the conversation, and `ham runs` and the Runs screen show `cancel recorded`.
- `ham runs` and the Runs screen show `session silent since <time>` when the service has missed two of a session's heartbeats and half a minute more. `ham runs --json` carries `cancelRequestedAt` and `sessionSilentSince`.
- `ham watch --json` carries `cancelRequestedAt` and `endRequestedAt`.
- `ham watch` and `ham pull` show the `Outside` row of the delivery card: the tokens the engine used outside the prompts that answered. `GET /v1/runs/{runId}` carries the sum as `cost.answeredTokens`.
- A new session of a run is given the messages you sent earlier in the run as your own words, in the order you sent them. The service supplies them from its record of the run's messages. This covers a session after the 8-hour limit, a session that follows a lost one and a fresh session. The service carries at most 16,384 bytes of message text and at most 100 messages. It leaves out the oldest messages first, and the new session is told how many were left out. These messages do not include text that you typed with an answer to a question.
- A message that `ham` shows as `may have reached Cline` is given to the new session after the delivered messages, with a line that says the earlier session may or may not have read it.
- When the service cannot supply the messages, the new session receives the record the earlier session kept, quoted as data, and its first prompt says so.
- A run says once when OpenCode does not take the command time limit in a session, and goes on.

### Changed

- A stop that the worker hears of ends the wait for the session within seconds instead of after 600 seconds. A session on Instances compute gets no read and keeps the 600 second wait.
- After a lost session the service waits 75 seconds before it decides which copy the next session starts from.
- A cancelled run whose session does not answer delivers the files the service read back from that session's storage when its checks leave no doubt, and otherwise the last saved copy. `ham cancel`, `ham watch` and the guides say this rule in the same words, and the card's `Lost` row names the copy the run ended with.
- The notice of a silent session says that the service reads the session's storage back when the service does so for the run, and no longer says that file changes are lost. A run with `run.recover_after_stop` off, a run on Instances compute and a run on a stage of an older release keep the earlier notice.
- After a recorded cancel, the notice for a silent session says that no new session starts. It says that the run ends when the service calls the session lost. If the session was asked to end, the sentence about its open question then says that nobody asks again.
- A session that starts from files read back is told so in its first words. Before, every later session was told that it starts from the last saved copy.
- A cancel that no session answers ends with the label of a run the harness ended, and the reason says when you stopped it. The label of such a run is the same in the card, the run list and the events.
- The service adds up the tokens of the `Outside` row from what each session reports, so the row is right for a run that lost a session.
- A run whose engine stopped a prompt while it repeated a wait on a long command is resumed without using up its automatic resume, up to three times in a session. A repeat counts as such a wait when the earlier identical call blocked for at least the larger of 5 seconds and the smaller of half of the wait bound and 50 seconds.
- Cline no longer counts a bounded wait that is sent again toward its guard on identical tool calls. A repeat is left out when the earlier identical call blocked for at least the larger of 5 seconds and the smaller of half of the wait bound and 50 seconds. Calls that return quickly count as before, and the repeats that are left out may take two hours in all.
- Every launch of an engine sets `HAMH_WAIT_S`, the bound of one wait on a background job: nine tenths of the run's command time limit, at most 240 seconds.
- The lifecycle pack starts a long background run in a process group of its own and writes the exit code into the end file after the command has returned. The wait is bounded by `HAMH_WAIT_S` seconds, with 100 as the fallback. It also ends when the job's process is gone, and then prints `JOB-GONE` if no exit code was written. A job that was ended from outside no longer reads as a success.
- The lifecycle pack and the default rules file no longer ask for a new number on every repeat of the wait. `ham rules init` updates a rules file that was never edited and leaves an edited file alone.

### Fixed

- `ham cancel` now sticks when the run's session is gone. The service records the cancel and starts no further session. It delivers the copy it chose, or ends the run `blocked` with the cancel as its reason when there is none.
- A cancel while a run delivers no longer discards the delivery.
- A cancel that arrives while the engine works through the goal loop's follow-up prompts ends the run as your stop also when it comes in the moment the harness asks its modules about a round. Before, such a run could end with the label of its last answered prompt.
- The stored conversation of a run with several sessions is read from every session. The notice that its end may be missing follows the run's last session.
- A message sent while Cline works through the goal loop's follow-up prompts no longer restarts Cline. Cline takes the message after the round it is working on. A message that Cline took behind the last round of the loop is sent once more when Cline is idle, so it is read. A message that can no longer go out shows the notice "not read; the run ended before this message was reached".
- A `/now` message that finds no turn to interrupt shows the notice "could not interrupt; delivered after this turn". This covers the goal loop's follow-up prompts, the time between two turns, a wait before a retry and the start of a session.
- The goal loop's goal text and its follow-up prompts name this task's goal card. A goal card that an earlier request left in the repository is no longer named.
- OpenCode runs get the command time limit: a shell command that names no limit runs up to `commands.timeout_seconds` (600 seconds by default), not 120 seconds. A limit the model names for a command is kept.
- A command that OpenCode stopped at its time limit shows as timed out in the run's records.
- Git commands work in a scratch worktree under the session's temp folder, under both engines. The review round can compare the change with the starting commit there.

## [5.22] - 2026-11-16

### Added

- `run.delivery_note`, on by default, sets whether the harness tells the engine how the run delivers. `ham config set run.delivery_note off` leaves the block out, so the engine reads your prompt first.
- A run that `ham resume` or `/retry` starts keeps the delivery-note setting of the run it comes from. A follow-up with `ham continue` uses the setting your config has when you start it.
- A stage of an older release refuses a start with `run.delivery_note` off. `ham` names the key and the two ways out: `ham config unset run.delivery_note`, or an update of the stage.
- The delivered zip says what the engine was told about the delivery: `EVIDENCE.md` quotes the block, and `evidence/direct.json` holds it as `deliveryNote`. A session that ended before its first prompt records no block.
- For a zip-only run whose zip holds a workflow file or a root `buildspec.yml`, the Detail row of `EVIDENCE.md` ends with the sentence the run card shows, and `evidence/direct.json` in the zip holds it as `zipHolds`.
- When a session is asked to end and its copy cannot be saved, `ham watch` and the run screen say whether the last saved copy is from before that request or that the run has no saved copy. The run screen says when a later try saved a copy after the request.
- The run screen's title and status block add `session asked to end`, `session silent` or `waiting for session <n>` after `active` while no session answers.
- `ham watch --json` includes the notices about copies since the newest stored copy in `copyNotices`, with `at`, `text` and `endRequest` members. A view without such notices has no `copyNotices`.
- The run screen's delivery card has an `Outside` row that counts engine tokens used outside prompts that answered, including goal-check rounds and failed prompts. It appears after the stored conversation is read in the background, later for long runs. `ham watch` and `ham pull` do not show this row.
- The screen of a paused or stalled run names `R` and says what it resumes: that run, a count of runs, or all paused and stalled runs.

### Changed

- The worker reads how a run delivers from the run's stored request, and the service no longer writes it into the request of every session. When the worker image alone is rolled back, a run that keeps its defaults starts again, and the earlier image tells the engine nothing about the delivery. A run with a setting the earlier image does not know, such as `run.delivery_note` off, does not start there. One deploy of the earlier release, which rolls the service and the worker image back together, stays the supported way back.
- The guide says that the block on how the run delivers also comes before the first prompt of a fresh chat inside a session, and that a prompt that begins with a slash follows the block like any other prompt.
- The clean-checkout test report no longer runs again a test command that the run log recorded as failed when a later logged run of the same suite passed. The Tests line then gives the passing count, and `evidence/test-report.json` names the command that was not run again.
- For the test report, the same suite means the same test runner with the same words and options. Only options that neither select tests nor can fail a run whose tests pass, such as `pytest -q` or `go test -count=1`, are left out of the comparison. A later run that left tests out, or that dropped a strict option such as `cargo test --locked` or `pytest -W error`, does not stand for the failed command.
- The lifecycle pack starts a long background run so that its shell writes the exit code into an end file, and waits for that file with a command bounded at 100 seconds, under the default command limit of both engines. Each repeat of the wait carries the next number, and the `lifecycle-check` skill uses the same two commands for the first call of the scanner kit.
- The default rules file tells a session to wait for a long build and for the first call of the scanner kit the same way: an end file, a command bounded at 100 seconds, and a new number for every repeat. Before, it asked for one blocking command. `ham rules init` updates a rules file that was never edited and leaves an edited file alone.
- The silent-session notice begins "No event from the run's session since <time>". Before, it began "No word from the run's session since". The guide distinguishes the newest event `ham` read from the last heartbeat the service received.
- An open question whose session is asked to end shows "<engine> needs you · its session was asked to end" instead of minutes left. `ham watch` and the status block say that an ended session cannot receive an answer and whether a new session will ask again.
- Questions are numbered across a run's sessions. Before, each session's first question was numbered 1.
- The status block of a zip-only run reads "PR none: this run delivers a zip" while the run works. Once a run has ended without a pull request it reads "PR none: this run delivered a zip" or "PR none". Before, both read "PR none yet".
- A run that has ended offers no cancel in the terminal app: the box title, the key lines and the command list leave it out, and `c` says that the run has ended.
- `ham pr` says that a paused or stalled run that delivered a zip has no pull request by design, and that a run that ended blocked or was cleared opens none.
- The guide explains that Tokens counts engine tokens across all sessions, how much of a run's total time is work time, whose allowlist entries `ham doctor` lists with several backends, and that a "did not start" card is kept only while `ham` stays open.

### Fixed

- In the terminal app, a second `R` on a run's screen runs the previewed `/resume --all`. Before, the second key press did nothing.
- The offer "Retry blocked run?" wraps its sentences instead of cutting them. Its line "Enter starts it · Esc cancels" stays in view on a short screen.
- The typing key line of a blocked run names the retry in full at 80 columns: "Esc browse (r retry)".
- The notice of a retry or a follow-up that did not start says "your text is kept" only when the box holds a text.
- `ham runs --json` writes a finished run's `phase` as `delivered`, matching `ham runs` and `ham watch --json`. Before, it wrote `delivering` with `status` set to `complete`.
- `ham doctor` indents repository allowlist entries under the `allowlist` line. Before, they appeared after the last check line.
- While a copy notice stands, `ham watch` does not print a `saved:` line for a copy from before the notice. Before, that line could appear up to a minute later and suggest a newer copy. After a notice that is no request to end, it says once that the last saved copy is from before the notice and names the command that downloads it.
- The card's `Lost` row and the run screen's past-tense sentence show both the session's last heartbeat and when the service called it lost. Before, they showed only the service's decision time.
- The run screen's stored conversation no longer ends with "[the last session's conversation was not closed: its last lines may be missing]" when the run's last session closed its conversation.
- `ham watch` prints "The run's session answers again." whenever a session starts after a lost session it reported. Before, it printed this only when one read included both the lost session and the new session.
- The zip of a follow-up of a run that was not delivered names the same workflow files in `EVIDENCE.md` as the run card.
- The service tries once more to write the event that says a session was lost when the first write fails. The run goes on into its next session either way.

## [5.21] - 2026-11-15

### Added

- `run.copy_every_seconds` sets the seconds between the worker's looks for changed files of a run, from 15 to 3,600 with a default of 15. `run.copy_every_minutes` keeps working. `ham` refuses a config that sets both keys and says to unset one of them.
- `ham config show` and the Settings screen show the interval in force on the row of `run.copy_every_seconds` while `run.copy_every_minutes` sets it, for example `600 seconds (run.copy_every_minutes)`.
- At the start of every session, the harness tells the engine how the run delivers, in a short block that begins `How this run delivers (written by the harness):`. The block comes before your prompt, which still reaches the engine as typed. The run's target sets what the block says, and the block has no setting of its own. A follow-up with `ham continue`, a run that `ham resume` starts and a run started again with `/retry` get the block for their own target. A later session of a run gets the block again, before the words on the earlier session.
- A `--s3-only` run is told that it delivers only a zip, that a zip takes files under `.github/workflows/` and a root `buildspec.yml`, and to name each such file it adds in its last message. A run that targets a repository is told which repository gets the pull request and that the delivery refuses a run that adds, changes or removes such a file. It is told to hold such a change back and name the file in its last message. Before, the engine had to guess which kind of run it was in, and a zip-only run could leave out a workflow file that its prompt asked for.

### Changed

- While the engine works, the worker looks for changed files every 15 seconds and saves a copy of the run's work when it finds a change. Before, it looked every minute. A look that finds no change stores nothing. A session that is stopped or dies loses about 15 seconds of file changes plus the time one copy takes, or more for a repository whose copies take long. A copy every 15 seconds does not save every write.
- After a slow copy, the next look waits nine times as long as git worked on the copy, five minutes at most, under every interval. A copy that failed is spaced the same way.
- `run.copy_every_minutes = 1` sends an interval of 60 seconds with the run. Before, one minute was the default and sent nothing.
- On an updated stage, a run started by an older `ham` that sets no interval is copied every 15 seconds.
- A stage of an older release has a longer timer of its own. A run that sets no interval, or sets 15, starts there and is copied on that timer until the stage is updated. It refuses an interval of 16 to 59 seconds: `ham` says `this stage predates copy intervals under one minute` and names the ways out.
- When a stage does not know the copy interval of a run, `ham` names the key your config sets, `run.copy_every_seconds` or `run.copy_every_minutes`.
- The backend takes a copy interval in `snapshotEveryS` of the start request from 15 seconds. Before, the lowest value was 60 seconds.
- The service writes how the run delivers into the request of every session, and a worker image of an earlier version refuses that request. No run starts when the worker image alone is rolled back. Roll the service and the worker image back together.
- The delivery rule of the default rules file ends with a new sentence: when the first words of the run are written by the harness, they say which kind of delivery the run has. `ham rules init` updates a rules file that was never edited and leaves an edited file alone.
- The guides state the bound of lost work as about 15 seconds of file changes, or the interval you set, plus the time one copy takes, or more for a repository whose copies take long. Every place that states the bound names the interval a user sets, and the guides call the timer's default a default.
- The run screen of `ham` redraws faster for a run with thousands of agents. A card or an agent row that did not change is not built again.

### Fixed

- The copies of a run that continues in a new session go on counting from the larger of the recorded number and the number of the copy the session started from. Before, after a failed upload two different copies could get the same number.
- `ham watch` without a terminal no longer shows a warning about a copy of an earlier session once that session is lost or a later session starts. Every notice stays in the run's notices and its stored conversation.
- The first prompt of a session that continues a run says that the earlier session reached its time limit or was lost. It says that the session starts from the last saved copy and that changes made after that copy may be missing. Before, it told the engine that the files are exactly what the earlier session left.
- A run goes on into its next session when the service has decided to start one and the event that announces the lost session cannot be written. Before, such a run could end.
- A copy that could not be stored after its git work ended no longer doubles the time limit of the git work of later copies. Before, four such failures during a storage outage raised that limit from five minutes to one hour.
- The Troubleshooting table of the user guide has rows for a run that ends `blocked` with exit 12 and no zip, for `ham watch` ending with `ended early`, for a run name that stays dim, for a run that shows no tags, and for the `WARN catalog` and `FAIL catalog` lines of `ham doctor`.

## [5.20] - 2026-11-14

### Added

- `run.copy_every_minutes` sets the minutes between copies of a run's work while the engine works, from 1 to 60 with a default of 1. Copies after a tool call and when the engine stops stay unchanged. No value turns copies off.
- A run started by `ham resume` or `/retry` keeps the copy interval of the run it comes from.
- A stage of an older release refuses a copy interval other than one minute. `ham` names `run.copy_every_minutes` and says to unset the key or update the stage. A value of 1 starts on any stage.
- `./setup.sh --update --allow-active-runs --allow-new-runs` keeps the stage starting runs while the update deploys. The update keeps the worker runtime and stops with nothing deployed if it would change that runtime. Setup says that the stage kept starting runs.
- The plan of `./setup.sh --update --allow-active-runs` says whether the stage starts new runs while the update deploys.
- The worker of a session that receives a termination signal while the engine works saves a copy of the work at once. If that copy fails, the run is told that the session was asked to end, and the worker tries again every 5 seconds while the session's machine lives.
- The run says when a copy of the work takes long and whether reading the work tree or storing the copy is slow. It says when that copy could not be saved. `ham watch` without a terminal prints each of these sentences once.
- The run screen and `ham watch` say when a run's session goes silent: since when nothing was heard and what the service does next.
- When the service starts a new session for a lost one, the run screen, `ham watch` and the card name the lost session, the new session and the copy it started from. `ham watch --json` carries `lostSessions`, and `silentSince` while a session is silent.
- `ham watch` without a terminal prints a `saved:` line when a copy of the run's work was saved, at most once a minute. Its `--json` view carries the newest copy as `savedCopy`.
- `ham watch` without a terminal prints the card of a blocked run with its `Saved` and `Tokens` lines.

### Changed

- The stage starts runs again as soon as the deploy of an update has finished, while the build goes on to make the client. `./setup.sh --update` prints `the deploy has finished: the stage starts runs again while the build goes on`. When it stops following the build, it says whether the stage already starts runs again or when it will.
- The stage opens before the update has filled the Go module store. A run that needs a Go module the release adds finds it once `./setup.sh --update` has ended.
- The plan of an update that deploys shows `label: the backend reports vA and will report vB after the deploy` when the version changes. It says when the number goes down.
- An update that deploys nothing says `the stage already runs this source tree`. It names the commit of the stage's record when the stage records another commit with the same source tree.
- `ham update` does not wait for your active runs before an update that deploys nothing on the stage. With an active run, it prints a line and asks setup for its plan first.
- `ham watch --json` writes the phase of a delivered run as `delivered`, as its line output does.
- Every wait for a copy of a run's work has a limit. A copy that does not return is given up, the run is told and the next minute tries again. Reading the work tree for one copy is given up after five minutes, or after ten times the time of the last stored copy when that is longer.
- A copy that could not be saved is tried again within a minute. The extra wait after a slow copy is at most five minutes, also with a longer copy interval.
- A copy names the last whole second before its files were read. `ham pull <run id> --snapshot` never names a time later than its contents.
- The copies of a run are numbered within the run. A run that continues in a new session goes on counting.
- A new session saves its first copy when a file changes. The copy it started from is saved already.
- The run screen, `ham watch` and the run list no longer offer a question that was open when its session was lost. The new session asks again when it needs your answer.
- The guides state one bound for lost work in every place: one minute of file changes plus the time one copy takes, and when it is more. They promise no copy at once for a session that is stopped from outside.

### Fixed

- The guides say what the service does with a lost session. After 600 seconds without a heartbeat it starts a new session from the last saved copy, and after 3 lost sessions in a row the run ends `stalled` with the last saved copy delivered. Before, the guides said that a missed heartbeat ends the run.
- The clean-checkout test report gives a result for a language whose only logged test commands name single test files, tests or filters. It runs the detected whole-suite command for that language in place of them.
- The `Tests` line and `EVIDENCE.md` say when the report ran a command in place of logged commands or left a logged command out, and why.
- The `Tests` line for a failed install names the command that did not run, also when no test command ran. When two installs fail, the report counts each skipped test command with the install that stopped it.
- The clean-checkout test report counts a command that chains two test suites for both languages. `dotnet test`, `rspec` and `phpunit` no longer hide the tests of other languages.
- A command the test report added that is stopped at its time limit is listed as not run. The report stays `ran`.
- `ham pull <run id> --snapshot` keeps a downloaded file that holds another copy. The second file is named `<run id>-snapshot-<n>-<first 12 characters of the commit>.bundle`.
- The stored conversation of a run that went on after a lost session no longer ends with a notice about an abnormal end. A line where the earlier session stopped says that its last lines may be missing.
- The detail of a run that ended after lost sessions names the time of the copy it delivers, also when the last session saved no copy of its own.
- `ham update --check` leaves nothing in the download folder. An update that is up to date, refused or not confirmed leaves nothing either. `ham update` and `ham update --check` remove the hidden folders that an interrupted `ham update` left there.
- `ham cancel` of a run without a live session says whether the run saved a copy of its work. It names `ham pull <run id> --snapshot` for a run that saved one.
- A build that deployed nothing and failed in a later step says `Nothing was deployed`.
- The `Next steps` of `./setup.sh` name `ham models` without a count. The README says six models.

## [5.19] - 2026-11-13

### Added

- A run keeps a copy of its latest work in your account while it works. The copy is saved every minute and after a tool call that changed a file.
- When the engine stops, the run saves the end state as the latest copy before it checks or delivers anything. A delivery that does not go through keeps this copy.
- `ham pull <run id> --snapshot` downloads the latest copy of a run that works or has ended in any way: complete, blocked, paused, stalled or cleared. The output says whether the copy is the work as the engine left it or an earlier copy, and when it was saved.
- The reason of a blocked run ends with where its work is and the command that downloads it.
- The run screen shows a `Saved` line with the time of the last copy. A run that cannot save a copy says so.
- `./setup.sh --update --wait-for-runs <minutes>` waits for the active runs of everyone on the stage before it deploys. It never cancels a run.
- A release that changes no file the stage runs gives the backend its version. `./setup.sh --update` deploys nothing for such a release and writes the stage's version label. The plan says `label: the backend reports vA and will report vB`.
- `scripts/deploy.sh --stage direct --relabel` writes the version label alone for a stage that already runs the source tree. It never lowers the label.

### Changed

- While an update waits for runs or deploys, the stage starts no new runs. A new run, a follow-up, a retry or a resume gets the sentence `This stage is being updated, so it starts no new runs. Try again in a few minutes.` Reading runs, downloading results, answering questions, sending messages, cancelling and editing tags keep working.
- An update that builds only the client deploys nothing, so the stage keeps starting runs during it.
- An update that deploys looks for active runs again after you confirm it: it pauses 45 seconds, then looks every 30 seconds until two looks in a row show no run. A run found there ends a plain `./setup.sh --update` with exit 7, and nothing is installed or built.
- `ham pull <run id>`, `ham clone <run id>` and `ham link <run id>` on a run without a zip say whether the run still works or how it ended, and name `ham pull <run id> --snapshot`.
- `ham update` waits for your own runs and then hands the rest of its wait limit to setup. One limit covers the runs of everyone on the stage.
- `ham update` ends with `Updated` after a release that changes no file the stage runs, and `ham doctor` shows equal versions.
- When the backend still reports an older version after an update, `ham update` names `ham doctor` and the command that deploys the commit again, `./setup.sh --update --force-deploy`.
- When the backend runs a version newer than the main branch, `ham update` names the deploy that sets its version.
- With Cline and its goal loop on, the usage totals of a run count a prompt that ended in a provider error and the goal-loop rounds between prompts. The totals are an estimate and can be lower than the bill of your AWS account.
- Lifecycle pack 1.16.0: the run log holds the exact command of each test step, with notes in parentheses.

### Fixed

- The clean-checkout test report installs the project's packages right before the first test command that needs them. A failed install skips only the tests that need it.
- The test report does not rerun text of the run log that is not a command. A command that could not run as written does not lead the `Tests` line.
- Resume and retry notices on the Runs screen fit the row at 80 and 120 columns. The row shows a short notice and a panel or card shows the whole text.
- A copy of the work is saved also when the engine removed or replaced the `.git` folder of the repository.

## [5.18] - 2026-11-13

### Changed

- When an update stops for a stage commit that the clone cannot place, the message names the cause that fits: a clone older than the stage, the same version, or a version that cannot be read. `ham update` says whether running it again helps and names the folder of its clone.

### Fixed

- `./setup.sh --update` and `ham update` now update a stage that was deployed from a public commit that the repository history no longer holds. Setup compares the stage's version with the clone's, part by part as numbers, and goes ahead when the stage's version is lower.

## [5.17] - 2026-11-13

### Added

- `scripts/deploy-preflight.sh --stage direct` checks whether a deploy can start and changes nothing. It checks the account, the Availability Zone mapping and the VPC range, and ends with `READY` only when all three pass.
- The deploy confirms its control endpoint before it reports success. It does not print the address.

### Fixed

- `scripts/deploy.sh` ends with a clear message on a machine without Python 3.11 or later.

## [5.16] - 2026-11-12

### Fixed

- `./setup.sh --update` keeps the stage's value of a setting when the new default would replace or delete resources, and the update goes through. Later updates keep the value until you export a value or `default`.
- Setup's plan names each kept value before anything is installed, with the export that takes the new default, such as `export HAMH_INSTANCES_TYPES=default`.

## [5.15] - 2026-11-11

### Added

- `ham update` updates the backend and then `ham` to the newest version on the main branch of the public repository. It fetches a copy of that version and runs its `./setup.sh --update`.
- `ham update --check` shows your `ham` and backend versions, the newest version with its commit and the changes between. It changes nothing.
- `ham update` asks once and waits until your own active runs end. It never cancels a run and does not stop anyone from starting one. `--yes` skips the question, `--wait <minutes>` sets the wait and `--no-wait` stops at once.
- The setting `update_source` names the repository that `ham update` reads. The word `off` turns `ham update` off.
- For a run that agreed to provider data sharing, `ham` switches the account's Bedrock data retention mode from `default` or `inherit` to `provider_data_share` before the start. One line names the account, the Region, both modes and the command that sets the mode back.
- In the terminal app, a run on a model that needs provider data sharing asks before it starts while the setting is off. `y` agrees for that run only.
- The run screen keeps the whole line about a switched mode in a `provider data sharing` card.

### Changed

- The default of `HAMH_INSTANCES_TYPES` is `m7g.4xlarge,m6g.4xlarge`, so a run can use the second type when EC2 has no capacity of the first. Export `HAMH_INSTANCES_TYPES=m7g.4xlarge` to use one type only.
- An update of a stage that has the Instances part and never chose its machine types stops before any stack change. Export `HAMH_INSTANCES_TYPES=m7g.4xlarge` to keep the machine the stage has, or `HAMH_INSTANCES_TYPES=default` to take the new list.
- A model that needs provider data sharing also runs in an account whose Bedrock data retention mode is `aws_review`.
- The help, `/help` and usage errors say "the coding agent" where they mean no single engine.
- The clean-checkout test report finds the test command of a Python project without test settings: `python3 -m pytest -q` for pytest files and `python3 -m unittest discover -v` for unittest files.
- Lifecycle pack 1.15.0: the self-check prints the flow it checks and asks of the quick path only what that path asks. `ham rules init` replaces an unedited 1.14.0 copy and keeps an edited one.
- The default rules have a `Delivery` section. `ham rules init` replaces an unedited earlier copy of the default rules and keeps an edited one.

### Fixed

- A run that delivers only a zip (`--s3-only`) keeps a workflow file under `.github/workflows/` or a root `buildspec.yml` in the zip and names each such file in the run's detail.
- The skills card and the review-round notice name the engine of the run.
- A run refused because its repository is not on the stage's allowlist names the command that allows it, `ham-admin repos allow cc:<name>`.
- A `--compute instances` run that found no EC2 capacity says so and names two ways on: start it again later, or start it without `--compute instances`.
- The `Tests` line says when a test command was stopped at its limit while it was still building, and that the report then says nothing about the tests.
- When no test command is found, the sentence lists where the report looked and says that a `.ham/test-command` file names the command.
- The clean-checkout test report installs the project's packages before test commands from the lifecycle log or the goal card, using `npm ci` or `pnpm install --frozen-lockfile` from the lockfile, or the packages of `requirements.txt` for Python commands. A failed install is named on the `Tests` line, with the tests listed as `NOT RUN`.
- A goal-loop run that changed no file says that it delivered no code and gives the command to try again from the same start.
- A run that the harness ended shows the same outcome label in its last stop digest and in its summary.
- Two setups of one build that end at the same moment no longer each leave the runner to the other. The last one removes it.
- A setup that stops following a shared build takes itself out of the deploy lock, so the other setup removes the runner.
- When setup cannot check whether the runner is still in use, it keeps the runner, prints a `RETAINED` line with the reason and ends with exit 8.
- A deploy that fails right after it takes the deploy lock releases the lock.
- A deploy lock held by `scripts/deploy.sh` or by a setup with `--build-on local` tells a second setup to wait for it to end.
- `./setup.sh --full` on a deployed stage checks the client folder only when it installs a client.
- A first full setup whose build failed after its deploy names `./setup.sh --update` as the command that finishes it.
- The scripted run of a task list through the terminal app gives every engine the task text as written, with its line breaks, and scores a run that delivered nothing as failed.

## [5.14] - 2026-11-10

### Added

- A deploy prints one `DEPLOY-SETTING` line for each stage setting. A change that replaces resources, lowers log retention or removes something needs a value you export.
- One deploy of a stage runs at a time, whatever the route. A second update stops with exit 7 and names the setup that holds the stage.
- A deploy that refuses before it changes anything prints `DEPLOY-REFUSED` and exits 3. Setup then says "The stage is unchanged." and removes the runner it installed.

### Changed

- An update of the commit the stage already runs only installs the client. `--force-deploy` deploys anyway, and an older commit needs `--revision`.
- An update installs the new client where you run `ham` and keeps the previous one beside it.
- Setup checks before the confirmation that it can write to the client folder. If it cannot, it stops with exit 1 and names `--prefix`.

### Fixed

- `./setup.sh --update` keeps every stage setting a stage has, such as the Instances part, the tool layer, the utility model, the research provider and log retention. Export `HAMH_<NAME>=default` to return a setting to its default.
- An update keeps the stage's tag `auto-delete=no` and its kind, `official` or `test`, also through the account file that `setup.sh` generates. Export `HAMH_KEEP_TAG` or `HAMH_STAGE_KIND` to change them.
- An update keeps the stage's operator and zone, also on a stage that an earlier release deployed. An update by another person stops with exit 7 unless you add `--change-operator`.
- Setup reads a stage setting exported under its earlier variable name as the current name, checks its value, shows it in the plan and passes it to the deploy. Two spellings with different values stop setup with exit 2.

## [5.13] - 2026-11-09

### Added

- Claude Fable 5.2 runs on OpenCode as well as on Cline. It needs the same agreement to provider data sharing: `--engine opencode --model fable --provider-sharing on`.

## [5.12] - 2026-11-09

### Added

- Claude Fable 5.2 can be chosen as `fable`. It needs the setting `run.provider_sharing` and an AWS account in provider data sharing mode.
- Add the setting `run.provider_sharing` and the flag `--provider-sharing on|off`. With it on, the prompts and answers of a run on a model that needs it go to the model's provider, which may keep them up to 30 days. It is off by default.
- Mark the models that need provider data sharing in `ham models` and in the model list of the terminal app, and refuse them before anything is sent while the setting is off.
- Show the setting and the account's Bedrock data retention mode in `ham doctor`.

## [5.11] - 2026-11-09

### Changed

- OpenCode runs now let a shell command run up to ten minutes, as Cline's do, and `commands.timeout_seconds` sets it for OpenCode too.

## [5.10] - 2026-11-08

### Added

- The model list offers four models on OpenCode: Claude Opus 5.5, Claude Sonnet 5.5, GPT-6.1 Sol and GPT-6 Astra. GLM 5.3 is not offered on OpenCode yet.
- Both engines now ship in one worker image.
- `engine/PARITY.md` lists every protection and tool built for engines and how each applies to every engine that runs. A test holds each row for both engines or names the exception.
- `--engine <name>` and `default_engine` choose the engine for a run, including `ham continue`. A start request without an engine uses Cline and keeps the older request format.
- The New run form has an Engine box beside the Target box. Press Up or Down while the Target box is focused to change the engine.
- `/engine <name>` chooses the engine for runs started in the terminal session without changing the config file. `ham engine <name>` reports availability and explains how to choose the engine.
- The model list supports a row for each engine, with a separate smoke record. The service refuses an engine and model pair without a passing record and names the pair.
- OpenCode runs have a harness-driven goal loop. Follow-up prompts ask whether the goal is complete, and the loop has no round or token cap.
- `AGENTD_DIRECT_TOOL_IDLE_S` sets the tool-idle limit in seconds (off for Cline, 3600 for OpenCode, and 0 disables it). A tool call with no engine output past the limit cancels the prompt and restarts the engine in a fresh session.
- `engines/opencode.toml` is accepted for OpenCode. `ham engine opencode show|check` reads it, but it has no setting yet.
- OpenCode 2.2.6 is the pinned release of the OpenCode engine.
- OpenCode loads rules through `instructions` and skills through `skills.paths` in a session configuration written by the harness.

### Changed

- Outcome sentences name the engine of the run, such as "OpenCode reported done", while Cline's sentences stay unchanged. `EVIDENCE.md`, pull request text and service answers also name that engine.
- The app's words about a run name its engine. A follow-up of a finished run uses the engine of that run.
- `/engines` lists the available engines and marks the engine of the run on screen.
- Rules and skills are checked on disk before the first model call for both engines.

## [5.09] - 2026-11-07

### Added

- Set the most KiB one clipboard copy carries with `ui.copy_limit_kib`, default 64 KiB. Accept 1 to 1,048,576 KiB.
- Set immediate messages with `run.max_interrupts`, default 5. Set questions with `run.max_questions`, default 3. Set user-requested fresh sessions with `run.max_fresh_sessions`, default 3. These counts apply to one run. Allow 0 questions.
- Set research file sizes with `research.max_file_mib`, default 1 MiB. Set unpacked sizes with `research.max_unpacked_mib`, default 200 MiB. Set total run sizes with `research.max_run_mib`, default 300 MiB.
- Set container-starting file signals with `run.container_signals`. Use the built-in list by default. Accept `default`, `none`, or one line of semicolon-separated entries. Signals include a Testcontainers dependency and a docker compose file. Also recognize `.ham/test-command` when it mentions docker.
- Set one code search's wall time with `AGENTD_TOOLS_SEARCH_WALL_S`. Default to 10 seconds.
- Set log record retention with `HAMH_LOG_RETENTION_DAYS`, default 30 days.
- Set pull request check length with `HAMH_PR_CHECK_MINUTES`, default 60 minutes. Set its build machine with `HAMH_PR_CHECK_COMPUTE`, default `small`.
- Configure the Instances machine with `HAMH_INSTANCES_TYPES`, `HAMH_INSTANCES_ROOT_FREE_GIB`, `HAMH_INSTANCES_WORKSPACE_GIB`, `HAMH_INSTANCES_LIFETIME_S`, and `HAMH_INSTANCES_IDLE_S`. Keep the existing defaults.
- Set Cline's output silence limit with `HAMH_PROVIDER_SILENCE_S`, default 900 seconds. Accept 60 to 3,600 seconds. Cancel the prompt when this limit is reached.
- Set setup build length with `HAMH_SETUP_BUILD_MINUTES`. Set its machine with `HAMH_SETUP_BUILD_COMPUTE`. Use these for the build in your own account. Make the minimum `HAMH_SETUP_AUTHORITY_HOURS` follow the build length.
- Set sub-agent result silence with `AGENTD_GOAL_HELPER_SILENCE_S`, default 1500 seconds. Set oldest sub-agent wait with `AGENTD_GOAL_HELPER_WAIT_S`, default 4500 seconds. Accept 1 to 86,400 seconds for each. Let 0 switch either limit off.

### Changed

- Allow runs lasting 30 days (720 hours), raised from 7 days (168 hours). Allow 256 sessions, raised from 64. Keep the default run length at 24 hours. Accept 1 to 720 for `run.max_run_hours`.
- Allow 43,200 minutes for `--input-wait`, `HAMH_INPUT_WAIT`, and `input_wait_minutes`. Raise the limit from 240 minutes. This answer window covers 30 days, the longest run. Cut each wait to the session's remaining time.
- Allow a delivered changed file up to 2 GB. Raise the limit from 100 MiB.
- Allow research searches requesting 20 results and 300 domains. Accept 1 to 20 for `ham-research search --max`. Raise that command's limit from 10.
- Allow 20 web addresses per research fetch call, raised from 5.
- Allow a prompt to name 150 web addresses.
- Allow 20 messages waiting for running Cline, raised from 3. End the message box title with the waiting count. Show this count when more than 3 messages are open.
- Allow pull request checks to build for 60 minutes. Raise the limit from 20 minutes.
- Allow both API functions 28 seconds to answer, raised from 15.
- Allow 10 repository name rules per stage, raised from 8.
- Bound messages after Cline's first apparent finish by remaining run time. Remove the 8-turn limit. Remove the 30-minute limit on extra work.
- Cancel the prompt after 25 minutes without a sub-agent result. Also cancel when the oldest open sub-agent reaches 75 minutes. End every sub-agent when cancelling. Tell Cline in the same session that they did not return. Let Cline finish with its own tools. Allow this recovery at most twice per run. End the run on a third stalled wait.
- Wait for quiet engine output after cancelling a prompt. Then send the next prompt. Resend it once if the engine answers immediately without a model call.
- Keep repositories whose checks start containers on the microVM under `--compute auto`. The Instances machine cannot run containers.
- Reject `--compute instances` for repositories whose checks start containers. End the run before any machine starts. Name the signal and file. Show the ways to change the choice.
- Allow request member `compute` to carry `containerSignals` in protocol 1.57.0. Keep the previous request when a run sets no list.
- Add `--network-wait-minutes N|full` to `./setup.sh --teardown` and `scripts/teardown.sh`. Wait for AWS to release the interface held by AgentCore. Accept 0 to 480 minutes for `N`. Let `full` mean 480 minutes. Set the setup default with `HAMH_SETUP_NETWORK_WAIT_MINUTES`, default 0. Keep the script default at 60 minutes.
- Name the network interface held by AgentCore during teardown. Include its id. Explain that AWS releases it up to 8 hours after runtime deletion. Print the command for running teardown again.
- Exit 9 when only network resources held by that interface remain. Change `./setup.sh --teardown` from exit 8. Change `scripts/teardown.sh` from exit 1.

### Fixed

- Prevent completed code from hitting the two hour run limit. Fix waits where sub-agents started further sub-agents that kept working.
- Keep research enabled for the whole run. Remove the shutdown about nine hours into a run. A default 24-hour run reaches this in its second session.
- Read every answer when searching a long run. Remove the limit of the first 50 control items.
- Count run messages by their bytes in the reply. Keep the message list loading for a full run.

## [5.08] - 2026-11-05

### Added

- Reject start requests larger than 6,225,920 bytes before sending them, counting quotes, backslashes and line breaks twice.
- Report the request limit, the largest content part and the largest file when a start request is too large, including service rejections with HTTP 413 `payload-too-large`.
- Reject attachment, rule, skill, continue and review files larger than the whole-request limit before reading them.

### Changed

- Allow up to 100 rule files per run.
- Allow up to 32 skills per run, leaving room for 25 custom skills alongside the lifecycle pack's seven.
- Show up to 32 rows in the run screen's skills card.
- Allow rule file names, attachment names and skill file paths up to 255 bytes.
- Accept any whole number for `max_nudges` in `continue.md`.
- Allow up to 262,144 bytes of text in an answer to a question or a message to a running Cline.
- Show message length as "N of 262,144 bytes" on the typing screen.
- Allow up to 4 MiB of message text per run.
- Keep up to 256 KiB of each command's output in the clean-checkout test report, retaining the last bytes and marking truncated output as cut. Set `AGENTD_REPORT_TAIL_KIB` from 4 to 4096 to change the size.
- Keep up to 32 report steps, plan up to 12 test commands, and retain command lines of up to 2,000 characters and reasons of up to 1,000 characters.
- Allow reports up to 16 MiB, shortening the longest outputs first when combined steps exceed the limit. Older `ham` clients show no test line for reports over 64 KiB.
- Allow each report command to run for up to 465 minutes while its session lives, without exceeding the run's own time limit. Set `run.report_command_minutes` from 0 to 465 minutes, or `AGENTD_REPORT_STEP_S` and `AGENTD_REPORT_BUDGET_S` up to 27900 seconds.
- Keep Cline's complete final message, up to 200,000 characters, in the run summary and `evidence/direct.json`, and show it whole in `ham`.
- Include the start and end of final messages over 32 KiB in `EVIDENCE.md` and pull requests, with a marker counting omitted characters and naming `evidence/direct.json`.
- Split pull request comment text into parts of at most 10,240 characters to fit the repository service limit.
- Keep up to 1,000 characters in the detail beneath the outcome label.
- Keep up to 96 tries, 96 model switches and 32 interventions in the run summary.
- Pass a brief of up to 16 KiB to the next slice.
- Keep event payloads of up to 16 KiB and post backlogs of large events in batches of at most 4 MiB.
- Search back to the first run unless `since` is given.
- List every plan entry and every tool-call edit in the chat view.
- Show chat blocks of up to 200,000 characters (100,000) and complete stored records of up to 2865 KiB.
- Store transcript records of up to 256 KiB by default, with `AGENTD_TRANSCRIPT_RECORD_CAP_BYTES` allowing up to 440 KiB.
- List up to 2,000 changed file paths.
- Give fresh sessions the user's complete task.
- Allow task notes of up to 200,000 bytes, include up to 24,000 bytes in the prompt, and keep a stop digest of up to 256 KiB.

### Removed

- Remove separate size limits for prompts, rule files, `continue.md`, `review.md`, attachments and skill files.
- Remove the limit on the number of attachments.
- Remove limits on the number of files in a skill and the depth of skill paths.
- Remove the 8,000-character limit on answers and messages to a running Cline.

### Fixed

- Return the whole prompt in run details when it exceeds 256 KiB.

## [5.07] - 2026-11-05

### Added

- Test steps marked NOT RUN for the container runtime show socket diagnostics and up to 2,048 bytes of runtime output, prefixed with `RUNTIME: `.

### Changed

- Write the DOX starter to root `AGENTS.md` before the first prompt, adding `THIRD-PARTY-NOTICES.md` when it contains the DOX framework.
- Commit the DOX starter before reading the run's base commit, excluding it from engine changes and the "no changes" label.
- Deliver the DOX starter even when a run ends early. Later sessions restore it from the saved bundle without another commit.
- Update the lifecycle pack to 1.14.0. The delivery skill completes and corrects the seeded tree at run end and removes the starter for a missed documentation ban.
- `ham rules init` replaces unedited lifecycle pack 1.13.0 copies and preserves edited copies.
- Remove the never-enforced 8 KB (before 5.06) and 9 KB (5.06) size advice from default rules; the opening now asks only for no secrets, with limits unchanged at 64 KiB per file and 32 files per run. `ham rules init` replaces unedited 5.06 defaults and preserves edited copies, where users may delete the size advice.

### Fixed

- Preserve container runtime processes and their child processes when the engine stops. Test containers remain available until `ham-containers down` after the report.
- Read gotestsum summary counts in Go test reports, calculating passed tests as total tests minus skipped tests and failures.
- Recognize `go run` and `go tool` invocations of gotestsum in test reports.
- Select the last command run even with `timeout` or leading environment settings, so a later passing run replaces an earlier failure in the report.

## [5.06] - 2026-11-05

### Added

- Configure multiple backends with `[[backend]]` tables containing `alias`, `apiEndpoint`, `region`, `awsProfile` and `customerContent`.
- Add top-level `defaultBackend` for commands that name no backend, and `customerContent` to declare whether the default backend is safe for customer content.
- Reject `--customer-content` starts unless the selected backend declares `customerContent = true`; customer content is disallowed by default.
- Add root `CHANGELOG.md` in Keep a Changelog format for every public version. Contributor rules require an `Unreleased` entry in the same change for each user- or maintainer-visible change.

### Changed

- Keep the three existing top-level configuration keys as the `default` backend. Clients with one backend behave as before.
- Read all backends concurrently in the Runs list with per-backend deadlines; merge runs newest first and show a backend column when two or more backends are configured.
- Show a separate banner for each unavailable, signed-out or slow backend without stopping reads from the others.
- Route commands for one run to its backend using the plain run ID; `--backend <alias>` skips the lookup.
- Require `--backend <alias>` or the start screen's Backend field when starting a run, unless `defaultBackend` is set.
- Check all backends concurrently with `ham doctor`.
- Make backends with versions older than the client supports read-only; show `mixed` in the title when backend versions differ.
- Make setup-wizard tests wait for the first status call or process exit instead of fixed time limits.
- Add `HAMH_TEST_WAIT_SCALE` (1-8) to extend remaining test time limits on slow or busy machines; the parallel scripts runner defaults to 4. Hung tests still fail.
- Default rules gain a "Dated rules" section for rule stamps in `YYYY-MM-DD HH:MM TZ` format. The agent flags stale or conflicting rules and requires user confirmation to change them.

## [5.05] - 2026-11-04

### Fixed

- Fixed PostgreSQL 16 startup on long session paths: it starts without a Unix socket, using TCP only. Early exits show the log tail and FATAL message; shutdown does not wait for open connections.

## [5.04] - 2026-11-03

### Added

- The `ham resume` and `/resume` commands start follow-up runs from paused or stalled work; `/resume --all` resumes all, and `R` in run lists asks for confirmation.
- The `run.max_run_hours` setting accepts 1 to 168 whole hours (default 24 hours) and takes effect from the next run; the `--max-run-hours <hours>` flag also sets it.
- New run marks: a yellow `=` for `paused` runs, which used their total time, and a magenta `~` for `stalled` runs, which lost their progress; both delivered their work.

### Changed

- Unfinished runs nearing the 8-hour microVM session limit continue from saved work in a new session under the same run id, until their total time is used up.

## [5.03] - 2026-11-03

### Changed

- Clean-checkout test reports use the repository's own test scripts and state what each script ran without.
- Lifecycle pack 1.13.0: run the failing test with the repository's test command before other edits. Full and auto commit the test and red record alone before code; quick: one commit, no record.

### Fixed

- Fixed finished runs showing `complete (delivering)` in `ham runs`, `ham status` and `ham watch`; they now show `complete (delivered)`. JSON keeps the stored phase.
- Fixed helper-agent reviews causing completed work to end as a stall; the run uses the reported-done label.

## [5.02] - 2026-11-03

### Changed

- The `ham` title band shows flame and animated smoke in five rows at 33 or more terminal rows; `ui.mascot_motion = false` stops motion in the band and empty Runs table.

## [5.01] - 2026-11-02

### Added

- The `ham config migrate [--dry-run]` command copies earlier settings into `~/.config/ham`, resumes interrupted copies and refuses differing files or symbolic links without overwriting them.
- The `setup.sh` installation keeps a relative link with the earlier command name beside `ham`.
- The `ui.deprecation_notices` setting controls earlier-name notices, defaults to on and takes effect after restart; `HAMH_NO_DEPRECATION_NOTICES=1` forces it off.

### Changed

- The empty Runs list mascot gains rocket flames and moving smoke; `ui.mascot_motion` defaults to on and takes effect immediately.
- The terminal app reads earlier settings read-only when `~/.config/ham` has no user content; writes exit 2 with migration guidance, and the current folder wins when both hold content.
- The terminal app, setup and deployment accept previous variable names; non-empty `HAMH_` values win, and setup and deployment refuse conflicting selectors.
- Agentd and lifecycle tools use `.ham` or an earlier repository folder for lifecycle pack records, refuse state in both and name that folder in default goals; user-written goals stay unchanged.
- The `./setup.sh --teardown` command covers both naming generations with one plan and confirmation; `--only legacy|current` limits coverage, and repositories remain in place.
- The `setup.sh --status` command reports `state=legacy` with exit 7 or `state=legacy-retained` with exit 8; `--doctor` fails with exit 3 and a FAIL line about the previous names.

## [5.00] - 2026-10-31

### Changed

- The project becomes Hyperscale Agent Meta Harness and the terminal app becomes `ham`.
- The variable prefix becomes `HAMH_`.
- AWS resource names use the `hamh-direct-*` prefix, and the project tag becomes `hyperscale-agent-meta-harness`.

## [4.42] - 2026-10-31

### Added

- Stages accept 1 to 8 repository names or wildcard rules through `./setup.sh --repo-name`, `repoNames` and `HAMH_REPO_NAMES`; updates preserve rules unless replacements are supplied.
- Full setup builds, checks and installs `ham-admin` alongside `ham`.

### Changed

- Updates refuse active runs before building with exit 7; `./setup.sh --update --allow-active-runs` defers the check but still refuses worker runtime changes while runs are active.
- Setup reuses a matching Go module store with a passed offline check, skipping the fill and full check.
- When no stage URL is set, `ham doctor` and `ham models --server` name the `api_endpoint` setting and say the URL ends in `/direct`.
- Unresolved stage addresses suggest `./setup.sh --status` or `ham config set api_endpoint <url>`. The Runs screen wraps long errors.

### Fixed

- Setup and deployment keep the stage's `owner` tag. Deployment refuses a differing `HAMH_OWNER` or account-file `owner` before building.
- `./setup.sh --build-on local` refuses a differing `HAMH_OWNER` with exit 7. On the default runner route, setup warns and continues with the stage's owner; the runner does not receive `HAMH_OWNER`.
- When the stage owns the destination, `./setup.sh --teardown` restores prior Bedrock invocation logging or unsets it; other destinations stay unchanged. Failures keep the record and exit 8.
- Teardown deletes queued secrets after their stacks are gone and exits 8 for incomplete deletion; runner cleanup retries caller IAM denials with the CloudFormation execution role.
- Teardown reports RETAINED only after CloudFormation accepts retention, shows AgentCore endpoint deletion progress, and explains retained network resources when a rerun holds only a VPC.
- Worker runtimes omit descriptions to prevent unintended runtime versions. A stage with an existing description gets one more runtime version at its next update.

## [4.41] - 2026-10-30

### Added

- Command-line help works before setup with `ham --help`, `ham -h`, `ham help`, `ham help <command>` and `ham <command> --help`.

### Changed

- `./setup.sh --teardown` empties the stage's two versioned buckets and installs no runner; it needs neither git nor a clone.
- Teardown limits deletion to stage-owned resources in the confirmed plan; resources that appear later remain untouched and make teardown incomplete.
- Noninteractive teardown requires `--account-id` with `--yes --acknowledge-teardown`; a missing ID exits 4 and a mismatched account exits 7.
- Stage and delivery repository owner tags and run-session's `TENANT` use the selected `accounts.json` entry's `owner`, falling back to the operator's `name`, then `ham-user`.

### Fixed

- Harness-protocol 1.52.0 groups test steps by runner, takes each group's largest counts and adds distinct count triples; counts stay absent if a test step lacks them.
- Fixed interactive client-only setup failing after four answers when `ham` is missing. The wizard asks for its source first; `./setup.sh --help` says at most six questions.
- Fixed setup modifying an existing `CDKToolkit` stack with a custom qualifier; it stops with exit 7 before creating resources and explains the required qualifier.
- Fixed full setup deployment failing when unresolved paths prevented the container from mounting `accounts.json`.
- Fixed setup marking stages complete without a deployment record when all stacks exist; they are partial, `--full` and `--update` redeploy, and `--status` prints state=partial (exit 5).
- Fixed local setup spinning: without `flock` or with bash older than 4.1, builds start without a slot; `flock` output or exit 126 or more stops the run with exit 2.

## [4.40] - 2026-10-30

### Added

- `setup.sh` defaults to full setup: it installs a CodeBuild runner, builds and deploys the stage, then downloads and configures the client; client-only installation is also available.
- `setup.sh` supports resumable operations, `--status`, `--doctor`, `--update` and `--teardown`, with runner or local builds and a read-only preflight.
- Client installation supports Apple Silicon Macs and Linux amd64 or arm64, checks downloads with SHA-256 and refuses Intel Macs with a reason.
- `HAMH_ACCOUNTS_FILE` selects one file for build and deploy tools without editing `accounts.json`; relative paths, missing files and directories are refused.

### Changed

- Default rules require the scanner kit before the last commit, give its command, and require the agent to run it in the background and save output to a file.
- The scanner kit reports its path and scan scope, includes uncommitted and untracked files, and limits fallback scopes to the 300 newest files.

### Fixed

- Fixed setup re-runs to check all nine stage stacks and current inputs before skipping deployment, check stored client bytes and complete interrupted Rust toolchain installs.
- Setup runner tries bucket writes up to three times with five-second pauses, so a completed build survives an S3 throttle.
- Setup preflight rejects `--invocation-logging enable-and-restore` unless `--build-on local` is selected, before creating configuration or infrastructure.

## [4.39] - 2026-10-28

### Added

- The scanner kit sorts findings by file and line, shows at most 40, and reports missing checks with `KIT-NOT-RUN <part>` and `missing=<parts>` while other checks continue.

## [4.38] - 2026-10-28

### Added

- Lifecycle pack 1.10.0 adds semgrep 1.78.0 scans of changed Python and shell files with pinned rules. The kit cannot scan when the rules package is unpublished.
- With `HAMH_SCANNER_KIT=off`, the kit reports `KIT-OFF`. Install or run failures emit `KIT-NOT-RUN` with a reason and exit 0; Cline logs NOT RUN and copies the line into its last message.

### Changed

- Default rules ask the agent with a scanner kit to scan changed files before the last commit. Findings must be fixed or explained as false positives in the repository's own form.

## [4.37] - 2026-10-28

### Changed

- Default rules tell the agent to compare failing tests' first error lines and read every differing error: tests already failing at the base because of this session can fail for a new reason.

## [4.36] - 2026-10-28

### Changed

- Default rules ask the agent before the last commit to list and read repository suppressions and reasons, check its diff for matches and add matching suppressions in the same form with its own reason.

## [4.35] - 2026-10-28

### Changed

- Default rules ask the agent before the last commit to list repository-suppressed IDs, check its diff for matches and, on a match, add the same suppression in the same form with its own reason.

## [4.34] - 2026-10-28

### Changed

- Default rules require checks after every change, even docs or comments, retries with redirect settings for missing paths or unwritable folders, and NOT RUN with a reason if still blocked.
- Default rules require suppression comments to match repository forms, rule ids and reasons; `ham rules init` replaces unedited installed copies and keeps edited copies.

## [4.33] - 2026-10-28

### Changed

- The lifecycle pack moves to 1.9.0 and the harness protocol to 1.50.0 with wording-only changes. Behaviour is unchanged.

## [4.32] - 2026-10-28

### Changed

- Lifecycle pack 1.8.0 generalizes contract and loop wording; `ham rules init` updates unedited 1.7.0 rules and loop skills, leaving edited files unchanged.

### Fixed

- Fixed slow process startup by capping the soft open-files limit for agentd and its child processes at 65536 by default, configurable with `AGENTD_OPEN_FILES_CAP`.

## [4.31] - 2026-10-27

### Added

- Run summaries record the engine identity under protocol 1.49.0; older summaries remain unchanged when identity is absent.

## [4.30] - 2026-10-27

### Added

- Agentd allows new successful tool calls before stall limits via `run.stall_new_calls`: 0 to 1000 calls between file changes, default 100; 0 disables the allowance, effective next run.
- Run evidence records the declared flow as `quick`, `full` or `none`; `ham pull`, `ham watch` and delivery cards show it, and `ham pull --json` includes it.
- Settings `run.cargo_no_debug_info` and `run.cargo_no_incremental` default to on for the next run; turning them off leaves the corresponding Cargo environment overrides unset.
- Settings `run.exclude_target_dir` and `run.outside_checkout_note` default to on for the next run; turning them off stops adding `target/` to the checkout's local exclude list and removes the outside-checkout goal note.

### Changed

- Reasoning defaults to `xhigh` for GPT-6.1 Sol and GPT-6 Astra, and `high` for Claude Opus 5.5, Claude Sonnet 5.5 and GLM 5.3; explicit levels override these defaults.
- Explicit reasoning levels a model does not support are rejected.
- Session check text marks unavailable checks `NOT RUN`, explains root, Docker socket and SysV shared-memory limits, and tells the agent to leave code unchanged for them.

### Fixed

- Fixed missing worker tools: every worker image family now includes `diffutils`, `patch` and `jq`, and a `pip` wrapper running `/usr/bin/python3.12 -m pip` was added.

## [4.29] - 2026-10-27

### Added

- The `ham` terminal app starts remote Cline runs on Amazon Bedrock AgentCore from Mac or Linux; runs continue with the laptop closed, and `ham watch` rebuilds run state when you return.
- Runs return an S3 zip with source, a git bundle and checksums; `ham pull` resumes downloads and checks SHA-256, while `ham clone` builds a local git repository from the bundle.
- `ham pr` prints the link to the CodeCommit pull request of a run.
- Bedrock is the only provider: choose Claude Opus 5.5, Claude Sonnet 5.5 (default), GPT-6.1 Sol, GPT-6 Astra or GLM 5.3 via `--model`, `HAMH_MODEL` or `ham config set default_model`.
- The `ham rules init` command installs a lifecycle pack with a rules file and seven skills; `ham rules edit` and `ham rules show` manage rules, with edits applying to the next run.
- Runs end with one of 15 fixed stop outcomes, without a quality verdict; "Cline reported done" requires a final Cline message and at least one changed file.
- Failed recovery shows "Cline needs you" and rings once: `p` messages, `s` starts fresh, `m` tries a model, `f` twice finishes. Runs ask up to 3 questions; unanswered runs deliver existing work.
