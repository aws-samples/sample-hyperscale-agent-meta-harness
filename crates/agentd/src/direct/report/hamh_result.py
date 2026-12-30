# The counts of one pytest run for the clean-checkout test report (issue 1543). agentd names this module in PYTEST_PLUGINS and its folder in
# PYTHONPATH. Both are taken out again before a test or a process of a test can see them, so no other run writes a file here.
import contextlib
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path[:] = [p for p in sys.path if p != HERE]
for name, sep in (("PYTHONPATH", os.pathsep), ("PYTEST_PLUGINS", ",")):
    own = os.environ.pop(name, "").partition(sep)[2]
    if own:
        os.environ[name] = own

PARTS = {"passed": ("passed", "xpassed"), "failed": ("failed", "error"), "skipped": ("skipped", "xfailed")}
NO_TESTS = {"", "warnings", "deselected", "rerun", "subtests passed"}


def pytest_terminal_summary(terminalreporter):
    with contextlib.suppress(Exception):
        stats = terminalreporter.stats
        unknown = set(stats) - NO_TESTS - {word for words in PARTS.values() for word in words}
        if unknown or any(getattr(r, "when", None) == "collect" for r in stats.get("error", ())):
            return
        shown = {word: [r for r in all_of if getattr(r, "count_towards_summary", True)] for word, all_of in stats.items()}
        counts = {part: sum(len(shown.get(word, ())) for word in words) for part, words in PARTS.items()}
        with open(os.path.join(HERE, "%d.json" % os.OWN_PID()), "w", encoding="ascii") as out:
            json.dump(counts, out)
