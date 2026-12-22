---
name: lifecycle-check
description: Check your own lifecycle records with the bundled script before your last message, and run the scanner kit on the files you changed. Use just before delivering, and again after any fix. The script reports which of the eight checks, LC-1 to LC-8, fail; the kit prints the findings of the pinned python and bash scanner rules, of bandit and of a secret-shape check, which this session cannot otherwise see.
---
# Self-check

1. From the repository root run the script by its exact path. A run sets HAMH_ENGINE_CONFIG_ROOT to the folder it placed your skills in, outside the
   repository; without it the path is the pack installed in the repository (.agents):
     python3 "${HAMH_ENGINE_CONFIG_ROOT:-.agents}/skills/lifecycle-check/scripts/lifecycle_check.py"
   A copy of the script anywhere else, also one inside the repository, is not this run's: do not search the disk for it. If the file does not exist, write
   "Not run: script not found" and check the list below by hand.
   --repo DIR names the repository to check, and --base REF names the commit your work started from (the "Base commit:" at the start of the goal card's ACHIEVABLE
   line does the same). If you cannot run it, log NOT RUN | lifecycle_check.py | <reason>.
2. It prints one line per check and a last line LIFECYCLE-CHECK PASS or FAIL, exits 1 on a failure, and writes nothing. When .ham/records names a folder it
   starts with a line LAYOUT records in <folder> (from .ham/records) and reads that folder; with `off` it starts with LAYOUT records off, prints NA: records off for
   the checks that need a record (LC-1, LC-2, LC-3, LC-5, LC-6 and the order part of LC-8) and runs the others; a value it cannot use is an ERROR line and exit 2.
   Without the file it reads the hidden default folders and prints no LAYOUT line. When only the folder of earlier runs (the one the first line of your prompt names) holds
   records it reads that folder and starts with LAYOUT records in <dir>; when both hold records it prints an ERROR line and exits 2. The paths below are the default ones:
   LC-1 research: .ham/research notes have question, sources, labelled findings and a decision (a heading inside a fenced code block counts for none)
   LC-2 context: .ham/context/INDEX.md rows the run added or changed have origin, date, sha256 and licence; hashes of files in the repository recompute
   LC-3 red-first: red records exist, and a commit with tests only comes before the first code commit
   LC-4 tests-kept: no test deleted, no skip added, the number of assertions not lower; on the quick path the run's commits only (--base, else the reflog; NA with none).
     With a base the count may fall from your own peak when you remove assertions you added, never below the level at the base; the line names both.
     A skip call (skipTest(, pytest.skip(, t.Skip() whose message starts NOT RUN: is named, not failed, right after an added
     line that finds the tool missing (which(, command -v, LookPath()
   LC-5 build-test: .ham/lifecycle/LOG.md is well formed, its last test run (not this script, the kit or a run noted (at BASE)) green and made after the last code commit
   LC-6 loop: GOAL.md has the five labels and numbered checks with commands; BLOCKED: names what is missing
   LC-7 delivery: AGENTS.md, README.md and the last commit message are in order
   LC-8 order: research or context came before code; no secret-shaped string in the records; no cleanup on exit that removes more than a checked temp folder (in the records folder and in the scripts your own commits touched after the base, else the reflog's; with neither, the records folder only)
3. Fix genuine defects in the work, commit, and run it again. Paste its last line into your closing message. A DOX-LINT line before it (a root that names scripts/dox_lint.py under Verification) is that lint's result, from the repository's own copy when there is one: it joins no check; fix what it names.
4. Do not backfill a red record or a log line from memory, edit the script, or rewrite history to make a line pass. If a step
   was missed and cannot be repeated, leave the line failing and say so in your closing message.
5. If the script cannot run (no python3, no git), write "Not run: <reason>" and check the list above by hand.
6. A pass shows that the records are in order. It does not show that the code is right: the checks of the goal card do that.

# Scanner kit

7. Before your last commit run the scanner kit beside it, by its exact path too:
     python3 "${HAMH_ENGINE_CONFIG_ROOT:-.agents}/skills/lifecycle-check/scripts/scanner_kit.py"
   It scans the python and shell files changed since your work started: the Base commit of the goal card, else the commit your clone had before your first commit,
   plus uncommitted files (--base REF or PATH arguments name other files). Its second line, KIT-SCOPE, names that commit and its source; via=all means no base was
   found and every file is scanned. The first call installs semgrep, the pinned rules and bandit and takes minutes: start it in the background and wait for
   kit.end:
     : >/tmp/kit.end; set -m; ( (<command>); echo $? >/tmp/kit.end ) >/tmp/kit.txt 2>&1 & echo $! >/tmp/kit.pid; set +m
     timeout ${HAMH_WAIT_S:-100} sh -c 'read p </tmp/kit.pid; until test -s /tmp/kit.end || ! read _ _ s _ </proc/$p/stat || test $s = Z; do sleep 1; done 2>/dev/null; test -s /tmp/kit.end || echo JOB-GONE'; tail /tmp/kit.txt
   While kit.end is empty, send line 2 again. JOB-GONE: the kit ended without a code, so read kit.txt. If kit.txt stops growing, read it and check that the
   kit still runs.
   Later calls take seconds: run them in the foreground.
8. KIT-FINDING lines give file:line, the rule and the message. The rule is a semgrep rule name, bandit/<test id> or secret-shape/<class>. Fix the code, or excuse a false
   positive in the form the repository uses for that scanner (semgrep and bandit each have their own comment: copy an existing one with its reason). Run the kit again until
   it prints KIT-PASS. A KIT-NOTE unchanged since base line is a finding on a line your work did not change: it is not counted, so leave that line alone.
9. A secret-shape finding is a URL with user:secret, a string literal assigned to a name that holds a secret, an AWS key id or a private key header. In a test, build the
   value from pieces at run time or use ${NAME}: the repository tree scan flags a literal. Bandit flags a hardcoded all-interfaces address (B104): in code bind to
   the loopback address; a test that needs the address as data builds it from pieces too, or carries the repository's bandit comment with the test id and reason.
10. The kit is not a test run: write no RUN line for it, and after you change code for a finding run the repository's tests again and log that run as usual.
11. A KIT-NOT-RUN line is not a failure: log NOT RUN | scanner_kit.py | <the reason on that line> and copy the line into your last message. It names the part
    (semgrep, bandit or both); the summary then ends with missing=<parts>, and the other parts have run. HAMH_SCANNER_KIT=off switches the kit off and it prints KIT-OFF.
12. A pass covers the pinned python and bash rules of one semgrep version, one bandit version and the secret shapes above. It is not the repository's own scanner check,
    which can hold more.
