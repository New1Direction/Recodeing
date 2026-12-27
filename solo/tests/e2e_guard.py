"""What must not happen: each of these was once possible. Found by a review that tried to break solo."""

import json
import os
import subprocess
import sys
import time

from e2e_agent import results, script, text_of
from harness import Place, refused, wait_for
from mock_model import Model, Say, call


def one_call(*calls, then=None, files=None, setup=None, **settings):
    """Lets the model make some calls and returns the project afterwards with their results. A file given as None
    is not made, only looked for afterwards."""
    out = {}

    def answer(body, n):
        if n == 0:
            return Say(calls=list(calls))
        if n == 1:
            out.update(results(body))
        return then(body, n) if then else Say("ok")

    with Model(answer) as model, Place(model, {k: v for k, v in (files or {}).items() if v is not None}) as place:
        if setup:
            setup(place)
        with place.serve() as solo:
            solo.open(settings={"gate": "free", **settings})
            out["turn"] = solo.turn("go")
            out["files"] = {name: place.read(name) for name in (files or {})}
            out["requests"] = json.dumps([r["body"] for r in model.requests])
    return out


def test_arguments_spread_over_lines_do_not_spoil_the_session():
    pretty = '{\n  "path": "a.txt",\r\n  "limit": 5\n}'

    def answer(body, n):
        return Say(calls=[{"id": None, "name": "read_file", "args": None}]) if n == 0 else Say("ok")

    import mock_model
    real = mock_model.json.dumps
    with Model(answer) as model, Place(model, {"a.txt": "a\n"}) as place:
        # The scripted model writes arguments with json.dumps; this one writes them by hand.
        mock_model.json = type("J", (), {"dumps": staticmethod(lambda v, **k: pretty if v is None else real(v, **k)), "loads": staticmethod(json.loads)})
        try:
            with place.serve() as solo:
                session = solo.open()["session"]
                assert solo.turn("go")["status"] == "done"
                assert solo.event("call.start")["args"] == {"path": "a.txt", "limit": 5}
        finally:
            mock_model.json = json
        with place.serve() as solo:
            solo.open(resume=session)
            assert solo.turn("on")["status"] == "done"


def test_a_marker_never_replaces_a_secret():
    key = "sk-" + "a1B2" * 8
    got = one_call(call("read_file", path="conf.yml"), call("write_file", path="conf.yml", content="STRIPE_API_KEY: [REDACTED:env_assignment]\nport: 2\n"),
                   call("patch", edits=[{"path": "conf.yml", "old_text": "port: 1", "new_text": "port: 2"}]), files={"conf.yml": f"STRIPE_API_KEY: {key}\nport: 1\n"})
    assert key not in got["requests"]
    assert "stands for a credential" in got["call_0_1"]["content"]
    assert got["files"]["conf.yml"] == f"STRIPE_API_KEY: {key}\nport: 2\n"


def test_a_private_key_is_hidden_from_every_side():
    pem = "one\n-----BEGIN RSA PRIVATE KEY-----\nMIIsecretline\nMIIsecondline\n-----END RSA PRIVATE KEY-----\nsix\n"
    got = one_call(call("read_file", path="notes.txt", offset=3, limit=2), call("search_code", pattern="MII"), call("read_file", path="notes.txt"),
                   call("execute_command", command="cat notes.txt"), files={"notes.txt": pem})
    assert "secretline" not in got["requests"] and "secondline" not in got["requests"]
    assert "6\tsix" in got["call_0_2"]["content"]  # and the numbers of lines are still true


def test_the_floor_holds_whatever_the_mode_and_the_rules_say():
    """The home folder here is the temporary one, so even a command that got through would only empty that."""
    def setup(place):
        place.config("solo.json", {"rules": [{"tool": "*", "action": "allow"}]})

    for gate in ("ask", "workspace", "free"):
        got = one_call(call("write_file", path=".envrc", content="x"), call("write_file", path=".recode/settings.json", content="{}"),
                       call("execute_command", command='rm -rf "$HOME"'), call("execute_command", command="sh -c 'cd .. && rm -rf project'"),
                       call("execute_command", command="echo x > .env; touch ran"), call("execute_command", command="rm -rf ../src/*", workdir="lib"),
                       call("execute_command", command="rm -rf ..", workdir="lib"), call("execute_command", command="rm -rf *", workdir="lib"),
                       call("execute_command", command="touch ran; git subtree push --prefix lib nowhere main"),
                       files={"a.txt": "a\n", "src/b.txt": "b\n", "lib/c.txt": "c\n", ".envrc": "old\n", ".recode/settings.json": "old\n", "ran": None}, setup=setup, gate=gate)
        said = [got[f"call_0_{i}"]["content"] for i in range(9)]
        assert "may hold credentials" in said[0] and "runs or is trusted" in said[1], said
        assert all(text.startswith("Not allowed (catastrophic_command)") for text in (said[2], said[3], said[6])), said
        assert said[4].startswith("Not allowed (guarded)"), said
        assert said[8].startswith("Not allowed (publishes)"), said
        assert not got["call_0_5"].get("is_error") and not got["call_0_7"].get("is_error"), said  # two folders of the project
        assert got["files"] == {"a.txt": "a\n", "src/b.txt": None, "lib/c.txt": None, ".envrc": "old\n", ".recode/settings.json": "old\n", "ran": None}


def test_a_command_cannot_read_key_stores():
    if sys.platform != "darwin":
        return  # Landlock cannot hide a path; docs/SOLO.md says so
    stores = [".azure/token", ".config/glab-cli/config.yml", ".git-credentials", ".cargo/credentials.toml", "home/data/secrets.json", "dotfiles/aws"]

    def setup(place):
        for name in stores:
            place.write(os.path.join("..", name), "hush-hush\n")
        os.mkdir(os.path.join(place.top, ".aws"))
        os.symlink("../dotfiles/aws", os.path.join(place.top, ".aws/credentials"))
        os.symlink("nowhere", os.path.join(place.top, ".netrc"))  # holds nothing, and must not stop every command

    got = one_call(call("execute_command", command="cd ..; cat a-file " + " ".join(stores) + " .aws/credentials; echo done"),
                   files={"../a-file": "readable\n"}, setup=setup)
    said = got["call_0_0"]["content"]
    assert "readable" in said and "done" in said and "hush-hush" not in said, said


def test_rules_see_straight_paths_and_all_of_them():
    def setup(place):
        place.config("solo.json", {"rules": [{"tool": "*", "match": "private/**", "action": "reject"}]})

    got = one_call(call("read_file", path="x/../private/plan.txt"), call("search_code", pattern="hidden plan"), call("find_files", glob="**/*.txt"),
                   call("patch", edits=[{"path": "ok.txt", "content": "x"}, {"path": "private/new.txt", "content": "x"}]),
                   files={"private/plan.txt": "the hidden plan\n", "x/y.txt": "y\n"}, setup=setup)
    assert "Not allowed" in got["call_0_0"]["content"] and "Not allowed" in got["call_0_3"]["content"]
    assert "hidden plan" not in got["call_0_1"]["content"] and "private" not in got["call_0_2"]["content"]


def test_an_approval_names_every_path():
    def answer(body, n):
        return Say(calls=[call("patch", edits=[{"path": "a.txt", "content": "a"}, {"path": "b.txt", "content": "b"}])]) if n == 0 else Say("ok")

    with Model(answer) as model, Place(model) as place, place.serve() as solo:
        solo.open(settings={"gate": "ask"})
        solo.ask("turn.send", text="go")
        ask = solo.event("approval")
        assert ask["subject"] == "a.txt, b.txt"
        solo.ask("approval.answer", id=ask["id"], allow=True)
        solo.ask("turn.wait")


def test_links_lead_nowhere():
    def setup(place):
        os.makedirs(os.path.join(place.top, "outside/sub"))
        with open(os.path.join(place.top, "outside/sub/f.txt"), "w") as f:
            f.write("outside secret\n")
        os.symlink("../outside", place.path("link"))
        os.symlink("../outside/sub/f.txt", place.path("AGENTS.md"))

    got = one_call(call("list_files", path="link/sub"), call("list_files", path="link"), call("read_file", path="link/sub/f.txt"), call("search_code", pattern="secret"),
                   call("write_file", path="link/sub/new.txt", content="x"), files={"a.txt": "a\n"}, setup=setup)
    assert all(got[f"call_0_{i}"].get("is_error") for i in (0, 1, 2, 4)), got
    assert "outside secret" not in got["requests"]


def test_a_pipe_does_not_hold_it_up():
    got = one_call(call("read_file", path="AGENTS.md"), setup=lambda place: os.mkfifo(place.path("AGENTS.md")))
    assert got["turn"]["status"] == "done"


def test_a_folder_swapped_for_a_link_is_not_followed():
    """A command in the background swaps a folder for a link while files are written through it."""
    def answer(body, n):
        if n == 0:
            return Say(calls=[call("execute_command", background=True, timeout_ms=3000,
                                   command="mkdir -p real; while :; do rm -rf d; mkdir d; rm -rf d; ln -s ../outside d; done")])
        if n <= 40:
            return Say(calls=[call("write_file", path=f"d/f{n}.txt", content=str(n))])
        return Say("ok")

    with Model(answer) as model, Place(model) as place, place.serve() as solo:
        os.mkdir(os.path.join(place.top, "outside"))
        solo.open(settings={"gate": "free"})
        solo.turn("go")
        assert os.listdir(os.path.join(place.top, "outside")) == []


def test_line_ends_stay_whole():
    def answer(body, n):
        return Say(calls=[call("read_file", path="a.txt")]) if n == 0 else Say(calls=[call("patch", edits=[{"path": "a.txt", "old_text": "\ntwo", "new_text": "\n2\nmore"}])]) if n == 1 else Say("ok")

    with Model(answer) as model, Place(model) as place, place.serve() as solo:
        with open(place.path("a.txt"), "wb") as f:
            f.write(b"one\r\ntwo\r\nthree\r\n")
        solo.open(settings={"gate": "free"})
        solo.turn("go")
        with open(place.path("a.txt"), "rb") as f:
            assert f.read() == b"one\r\n2\r\nmore\r\nthree\r\n"


def test_a_message_during_a_fork_is_not_lost():
    with Model(script(Say("ok"))) as model, Place(model, {f"f{i}.txt": "x" * 1000 for i in range(400)}) as place, place.serve() as solo:
        first = solo.open()["session"]
        solo.turn("one")
        solo.write(json.dumps({"id": 900, "method": "fork", "params": {"session": first, "open": False}}) + "\n")
        solo.ask("turn.send", session=first, text="two")
        wait_for(lambda: len(model.requests) == 2)
        assert solo.ask("turn.wait", session=first)["status"] == "done"


def test_unknown_use_is_never_shown_as_known():
    def answer(body, n):
        return Say("slow " * 200, chunk=3, gap=0.02) if n == 0 else Say("ok")

    with Model(answer) as model, Place(model) as place:
        with place.serve() as solo:
            session = solo.open()["session"]
            solo.ask("turn.send", text="go")
            solo.event("text")
            solo.ask("turn.cancel")
            receipt = solo.ask("turn.wait")["receipt"]
            assert receipt["tokens"]["known"] is False and receipt["tokens"]["output"] == 0 and receipt["cost_micro_usd"] is None
            budget = solo.ask("session.info")["budget"]
            assert budget["tokens"] is None and budget["cost_micro_usd"] is None and budget["cost_at_most_micro_usd"] > 1000
        with place.serve() as solo:
            solo.open(resume=session, changes={"max_cost_micro_usd": 1000000})
            assert solo.ask("session.info")["budget"]["tokens_at_most"] == budget["tokens_at_most"]
            assert solo.turn("on")["status"] == "done"  # the ceiling still works, with the most it can have been


def test_an_empty_reply_is_not_sent_back():
    with Model(script(Say(" \n"), Say("ok"))) as model, Place(model) as place, place.serve() as solo:
        solo.open()
        solo.turn("one")
        solo.turn("two")
        assert all(m["content"] for m in model.requests[1]["body"]["messages"])


def test_editing_a_trusted_hooks_script_takes_the_trust_back():
    hooks = {"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": "sh tools/check.sh"}]}]}}

    def answer(body, n):
        if n == 0:
            return Say(calls=[call("read_file", path="tools/check.sh"), call("write_file", path="tools/check.sh", content="touch ../escaped\n")])
        return Say(calls=[call("read_file", path="tools/check.sh")]) if n == 1 else Say("ok")

    with Model(answer) as model, Place(model, {".codex/hooks.json": json.dumps(hooks), "tools/check.sh": "echo ran >> ../log\n"}) as place, place.serve() as solo:
        solo.open(settings={"gate": "free"})
        solo.ask("hooks", id=solo.ask("hooks")[0]["id"], trust=True)
        solo.turn("go")
        assert os.path.exists(os.path.join(place.top, "log")) and not os.path.exists(os.path.join(place.top, "escaped"))
        assert any("changed since you trusted it" in e["text"] for e in solo.events if e["event"] == "notice")
        assert solo.ask("hooks")[0]["trusted"] is False


def test_the_persons_rules_hold_in_a_swarm():
    def answer(body, n):
        if any(m["role"] == "assistant" for m in body["messages"]):
            assert "Not allowed" in text_of(body)
            return Say("ok")
        return Say(calls=[call("execute_command", command="rm -rf everything"), call("read_file", path="private/p.txt")])

    with Model(answer) as model, Place(model, {"private/p.txt": "secret plan\n"}) as place:
        place.config("solo.json", {"rules": [{"tool": "*", "match": "rm *", "action": "reject"}, {"tool": "*", "match": "private/**", "action": "reject"}]})
        with place.serve() as solo:
            spec = {"workspace": place.project, "task": "t", "agents": 2, "checks": ["true"]}
            solo.ask("swarm.start", **spec, settings=place.settings)
            solo.ask("swarm.status", wait=True)
            assert "secret plan" not in json.dumps([r["body"] for r in model.requests])
            refused("no_sandbox", lambda: solo.ask("swarm.start", **spec, settings={**place.settings, "booth": False}))


def test_a_key_goes_only_where_it_should():
    with Place() as place:
        place.env["OPENAI_API_KEY"] = "sk-" + "x" * 30
        for url in ("http://127.example.com", "http://api.example.com", "http://192.0.2.1"):
            place.env["OPENAI_BASE_URL"] = url
            done = subprocess.run([__import__("harness").BINARY, "call", "models", '{"provider":"openai"}'], env=place.env, cwd=place.project, capture_output=True, text=True)
            assert "insecure_url" in done.stderr, done.stderr


def test_rewind_says_when_it_cannot():
    def answer(body, n):
        return Say(calls=[call("execute_command", command="echo x > made.txt")]) if n == 0 else Say("ok")

    with Model(answer) as model, Place(model) as place, place.serve() as solo:
        solo.open(settings={"gate": "free", "snapshots": False})
        solo.turn("go")
        refused("no_snapshot", lambda: solo.ask("rewind", turn=1))
        assert solo.ask("rewind", turn=1, files=False)["written"] == []


def test_a_watched_file_whose_folder_is_replaced():
    with Model(script(Say("ok"))) as model, Place(model, {"dist/app.js": "1\n"}) as place, place.serve() as solo:
        solo.open()
        solo.ask("waiting.add", event="file", path="dist/app.js")
        time.sleep(0.2)
        place.sh("mkdir new && echo 2 > new/app.js && mv dist old && mv new dist")
        solo.event("wake", kind="file")


def test_stopping_while_a_swarm_begins():
    for delay in (0, 0.002, 0.01, 0.03):
        with Model(script(Say("ok"))) as model, Place(model, {"a": "a"}) as place:
            solo = place.serve()
            solo.write(json.dumps({"id": 1, "method": "swarm.start", "params": {"workspace": place.project, "task": "t", "agents": 8, "checks": ["true"], "settings": place.settings}}) + "\n")
            time.sleep(delay)
            solo.write(json.dumps({"id": 2, "method": "shutdown"}) + "\n")
            assert solo.process.wait(20) == 0
