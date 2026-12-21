# Review lanes

The built-in spec of `ham review`. Each `## <name>` section is one lane: one review run that answers the question under its heading.
The `## skeptic` section is the question each lane's skeptic answers about that lane's report. `ham review <runId> --spec FILE`
replaces this text whole.

## fixture-reachability
For every test fixture, sample file and stand-in that the change adds or uses, does a test reach it through the code path it
claims to exercise? Name each one that no test reaches, with the file and line that show it.

## effects-on-existing
Which existing files, records, outputs, documents and claims does the change alter or make untrue? Name each one with its file
and line.

## behaviour-and-mutation
Which behaviour did the change alter, and would a test fail if that changed line were reverted or altered? Name each changed
place that no test would catch.

## goals-and-scope
Do the change, its goal and its tests agree with the stated scope and with the repository's rules (its AGENTS.md files)? Name
each mismatch.

## skeptic
Treat each finding as wrong until the source at the proposed head shows it: a finding stands only when its quotation is at the line it names and the defect follows from that text.
