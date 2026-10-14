#!/usr/bin/env python3
"""Protected, black-box behavior checks for the four ImOrb campaign defects."""
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

n = int(sys.argv[1])
assert n in (7, 8, 9, 10)
if n == 9:
    code = """
import {runAgentTool} from './worker/agent_tools.ts';
import {mkdtempSync,mkdirSync,rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
const d=mkdtempSync(tmpdir()+'/dogfood-'); mkdirSync(d+'/out');
try {
  for (const [command, expected] of [['false | cat',1], ['printf ok | cat',0]]) {
    const r=await runAgentTool({op:'tool',root:d,name:'execute_command',args:{command},timeout_secs:5},d+'/out');
    if(r.data?.exit_code !== expected) throw Error(command+': expected '+expected+', got '+JSON.stringify(r));
  }
} finally {rmSync(d,{recursive:true,force:true});}
"""
    subprocess.run(["bun", "-e", code], check=True)
    sys.exit(0)

subprocess.run(["cargo", "build", "--offline", "--locked", "--bin", "orbd"], check=True)
binary = str(Path("target/debug/orbd").resolve())
with tempfile.TemporaryDirectory(prefix="dogfood-check-") as tmp:
    home = Path(tmp)

    def cli(*args):
        r = subprocess.run([binary, "host", "--home", tmp, *args], capture_output=True, text=True)
        print(r.stdout, end="")
        print(r.stderr, end="", file=sys.stderr)
        return r

    def register(command="true", url="https://example.com/acme/demo"):
        spec = f'''id="demo"
url={json.dumps(url)}
identity="alias/acme/demo"
default_branch="main"
[[tests]]
name="test"
command={json.dumps(command)}
[verification]
test="test"
[restrictions]
'''
        path = home / "project.toml"
        path.write_text(spec)
        return cli("project", "add", "--file", str(path))

    if n == 7:
        assert register().returncode == 0, "valid command refused"
        for command in ("", "   "):
            assert register(command).returncode != 0, "empty verification command accepted"
    elif n == 8:
        for scheme in ("https", "http"):
            url = f"{scheme}://example.com/acme/demo"
            assert register(url=url).returncode == 0
            r = cli("project", "resolve", url)
            assert r.returncode == 0 and r.stdout.strip() == "demo", "registered URL did not resolve"
            assert cli("project", "resolve", f"{scheme}://example.com/other/demo").returncode != 0
    else:
        assert cli("agent", "list").returncode == 0
        (home / "check.log").write_text("verified bytes\n")
        manifest = json.dumps({"files": [{"path": "check.log", "sha256": hashlib.sha256((home / "check.log").read_bytes()).hexdigest()}]})
        (home / "manifest.json").write_text(manifest)
        with sqlite3.connect(home / "host.db") as db:
            db.execute("INSERT INTO proof_bundles VALUES ('probe',1,?,?,1,0)", (tmp, hashlib.sha256(manifest.encode()).hexdigest()))
        valid = cli("agent", "proof", "probe", "--json")
        assert valid.returncode == 0 and json.loads(valid.stdout)["digests_ok"] is True
        (home / "manifest.json").write_text('{"files":[]}')
        tampered = cli("agent", "proof", "probe", "--json")
        assert tampered.returncode != 0 or json.loads(tampered.stdout)["digests_ok"] is False, "rewritten manifest was trusted"
print(f"task {n} behavior check passed")
