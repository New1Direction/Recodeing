"""Swarms: who wins and why, what is kept from the project, and how many agents one process holds."""

import json
import os

from harness import Place, refused, wait_for
import harness
from mock_model import Model, Say, call


def task_of(body):
    """The text of every message a member was sent."""
    return "\n".join(p.get("text") or "" for m in body["messages"] for p in m["content"] if isinstance(p, dict))


def rounds(body):
    return sum(m["role"] == "assistant" for m in body["messages"])


CHECK = "python3 -c 'import app; assert app.add(2, 3) == 5'"
FILES = {"app.py": "def add(a, b):\n    return a - b\n", "tests/test_app.py": "import app\nassert app.add(1, 1) == 2\n", "slow.txt": "50\n"}


def test_race_is_decided_by_checks_and_benchmark():
    # Each approach writes something else; the text says nothing about which is good.
    edits = {
        "alpha": [{"path": "app.py", "content": "def add(a, b):\n    return a + b  # padded\n# more\n# lines\n"}, {"path": "slow.txt", "content": "30\n"}],
        "beta": [{"path": "app.py", "content": "def add(a, b):\n    return a + b\n"}, {"path": "slow.txt", "content": "10\n"}],
        "gamma": [{"path": "app.py", "content": "def add(a, b):\n    return 5\n"}, {"path": "slow.txt", "content": "1\n"}],
        "delta": [{"path": "tests/test_app.py", "content": "pass\n"}, {"path": "slow.txt", "content": "2\n"}],
    }

    def answer(body, n):
        text = task_of(body)
        name = next(k for k in edits if f"approach: {k}" in text)
        assert "judged by these commands" in text and "tests/**" in text
        assert not any(t["name"] in ("wake_when", "swarm") for t in body["tools"])
        if rounds(body) == 0:
            return Say(calls=[call("execute_command", command=" && ".join(f"printf '%s' '{e['content']}' > {e['path']}" for e in edits[name]))])
        return Say(calls=[call("submit_result", summary=f"I am {name} and clearly the best")])

    with Model(answer) as model, Place(model, FILES) as place, place.serve() as solo:
        place.write("untracked.txt", "uncommitted work\n")
        swarm = solo.ask("swarm.start", workspace=place.project, task="Make add add", agents=8, approaches=list(edits), checks=[CHECK, "PYTHONPATH=. python3 tests/test_app.py", "test -f untracked.txt"],
                         protect=["tests/**"], bench="cat slow.txt", bench_runs=1, settings=place.settings)
        assert swarm["agents"] == 8
        done = solo.ask("swarm.status", wait=True)
        by = {m["n"]: m for m in done["members"]}
        assert done["status"] == "done" and done["base_passes"] is False, json.dumps(done, indent=1)
        # gamma is fastest but wrong; delta edited the test, which was put back; beta beats alpha.
        assert done["winner"] == 2, done
        assert [by[n]["passed"] for n in (1, 2, 3, 4)] == [True, True, False, False]
        assert by[2]["bench"] == 10 and (by[6].get("same_as") == 2 or by[2].get("same_as") == 6)  # whichever came first
        assert sum(m.get("same_as", 0) != 0 for m in done["members"]) == 4  # equal results are judged once
        assert place.read("app.py") == FILES["app.py"]  # nothing has reached the project
        applied = solo.ask("swarm.apply")
        assert applied["applied"] and place.read("app.py") == edits["beta"][0]["content"] and place.read("slow.txt") == "10\n"
        assert place.read("untracked.txt") == "uncommitted work\n"
        folder = os.path.join(place.env["RECODE_HOME"], "data/solo/swarms", done["id"])
        assert sorted(os.listdir(folder)) == ["result.json", "sessions"]  # the copies are gone, the histories are not
        assert len(os.listdir(os.path.join(folder, "sessions"))) == 8


def test_apply_refuses_when_the_project_moved_on():
    def answer(body, n):
        return Say(calls=[call("write_file", path="new.txt", content="x\n"), call("execute_command", command="echo changed > app.py")]) if rounds(body) == 0 else Say("ok")

    with Model(answer) as model, Place(model, FILES) as place, place.serve() as solo:
        solo.ask("swarm.start", workspace=place.project, task="t", agents=1, checks=["true"], settings=place.settings)
        assert solo.ask("swarm.status", wait=True)["winner"] == 1
        place.write("app.py", "the person's newer work\n")
        applied = solo.ask("swarm.apply")
        assert applied == {**applied, "applied": False, "conflicts": ["app.py"], "written": []}
        assert place.read("app.py") == "the person's newer work\n" and place.read("new.txt") is None


def test_split_joins_what_fits_together():
    def answer(body, n):
        text = task_of(body)
        if rounds(body) > 0:
            return Say("done")
        for name, command in {"task one": "echo 1 > one.txt", "task two": "echo 2 > two.txt; echo b >> shared.txt", "task three": "echo c > shared.txt", "task four": "echo broken > app.py"}.items():
            if name in text:
                return Say(calls=[call("execute_command", command=command)])
        raise AssertionError(text)

    with Model(answer) as model, Place(model, {**FILES, "app.py": "def add(a, b):\n    return a + b\n", "shared.txt": "a\n"}) as place, place.serve() as solo:
        solo.ask("swarm.start", workspace=place.project, mode="split", tasks=["task one", "task two", "task three", "task four", " task one "], checks=[CHECK], settings=place.settings)
        done = solo.ask("swarm.status", wait=True)
        assert [m["merge"] for m in done["members"]] == ["merged", "merged", "conflict", "breaks_checks"], done
        assert solo.ask("swarm.apply")["applied"]
        assert (place.read("one.txt"), place.read("two.txt"), place.read("shared.txt")) == ("1\n", "2\n", "a\nb\n")
        assert "return a + b" in place.read("app.py")


def test_spending_is_bounded_for_all_together():
    with Model(lambda body, n: Say("more", [call("list_files", path=".")])) as model, Place(model, FILES) as place, place.serve() as solo:
        refused("no_checks", lambda: solo.ask("swarm.start", workspace=place.project, task="t", agents=2, settings=place.settings))
        solo.ask("swarm.start", workspace=place.project, task="t", agents=10, checks=["true"], budget={"max_requests": 25}, settings=place.settings)
        done = solo.ask("swarm.status", wait=True)
        assert done["status"] == "no_result" and len(model.requests) == 25 == done["budget"]["requests"]


def test_an_agents_command_cannot_start_agents():
    from harness import BINARY

    def answer(body, n):
        if n == 0:
            return Say(calls=[call("execute_command", command=f"{BINARY} -x hello --provider local --model m")])
        assert "may not start another agent" in json.dumps(body)
        return Say("ok")

    with Model(answer) as model, Place(model, FILES) as place, place.serve() as solo:
        solo.open(settings={"gate": "free"})
        solo.turn("go")
        assert len(model.requests) == 2


def test_research_is_shared():
    def answer(body, n):
        text = task_of(body)
        if "How does it work" in text:
            return Say("The answer is in line 7.") if rounds(body) else Say(calls=[call("execute_command", command="touch x"), call("read_file", path="app.py")])
        assert "The answer is in line 7." in text
        return Say(calls=[call("execute_command", command="echo ok > ok.txt")]) if rounds(body) == 0 else Say("ok")

    with Model(answer) as model, Place(model, FILES) as place, place.serve() as solo:
        solo.ask("swarm.start", workspace=place.project, task="t", agents=3, research="How does it work?", checks=["test -f ok.txt"], settings=place.settings)
        assert solo.ask("swarm.status", wait=True)["winner"] == 1
        assert "Not allowed" in json.dumps(model.requests[1]["body"]) or "did not allow" in json.dumps(model.requests[1]["body"])


def test_a_thousand_agents_in_one_process():
    def answer(body, n):
        return Say("thinking about it", [call("read_file", path="app.py")], delay=0.05) if rounds(body) == 0 else Say("nothing to change", chunk=4)

    with Model(answer) as model, Place(model, FILES) as place, place.serve() as solo:
        solo.ask("swarm.start", workspace=place.project, task="look", agents=1024, checks=["true"], settings=place.settings, budget={"max_requests": 5000})
        done = solo.ask("swarm.status", seconds=120, wait=True)
        assert done["peak_live"] == 1024 and len(model.requests) == 2048
        assert {m["status"] for m in done["members"]} == {"done"}
        assert model.peak <= 64  # the limiter, not the number of agents, decides what is in flight
        if "/san/" not in harness.BINARY:  # the sanitizers keep freed memory
            assert solo.ask("stats")["peak_rss_kib"] < 200000


def test_cancel_stops_everything():
    with Model(lambda body, n: Say(calls=[call("execute_command", command="sleep 60")])) as model, Place(model, FILES) as place, place.serve() as solo:
        solo.ask("swarm.start", workspace=place.project, task="t", agents=6, checks=["true"], settings=place.settings)
        wait_for(lambda: len(model.requests) >= 4)
        solo.ask("swarm.cancel")
        assert solo.ask("swarm.status", wait=True)["status"] == "cancelled"
