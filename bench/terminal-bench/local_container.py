"""A stand-in for a task container that needs no Docker. For tests only: it isolates nothing.

A container's folders (`/app`, `/logs`, `/tests`, `/tmp`, `/usr/local/bin`) become folders under one
temporary folder, and the commands that an adapter or a verifier sends are run on this machine with
those paths put in. The same goes for the shell scripts that are uploaded, such as a task's check. The
home folder is a new one too, so no program finds the settings of whoever runs the tests. What a
script builds out of variables is not translated.

As a Harbor environment: `--environment-import-path local_container:LocalContainer`.
"""

from __future__ import annotations

import asyncio
import os
import re
import shutil
import signal
import tempfile
from pathlib import Path
from typing import Any, override

from harbor.environments.base import BaseEnvironment, ExecResult

FOLDERS = ("app", "logs/agent", "logs/verifier", "logs/artifacts", "tests", "tmp", "root")
MAPPED = re.compile(r"(?<![\w./-])/(app|logs|tests|tmp|solution|usr/local/bin)(?![\w.-])")
KEPT = ("PATH", "LANG", "TMPDIR")


class LocalContainer(BaseEnvironment):
    root: Path | None = None

    @staticmethod
    @override
    def type() -> str:
        return "local-test"

    @override
    def _validate_definition(self) -> None:
        pass

    @override
    async def start(self, force_build: bool) -> None:
        self.root = Path(tempfile.mkdtemp(prefix="local-container-")).resolve()
        for folder in (*FOLDERS, "usr/local/bin"):
            (self.root / folder).mkdir(parents=True, exist_ok=True)

    @override
    async def stop(self, delete: bool) -> None:
        if self.root:
            shutil.rmtree(self.root, ignore_errors=True)

    def inside(self, text: str) -> str:
        """`text` with every container path in it turned into the real one."""
        return MAPPED.sub(lambda found: f"{self.root}{found.group(0)}", text)

    @override
    async def exec(
        self,
        command: str,
        cwd: str | None = None,
        env: dict[str, str] | None = None,
        timeout_sec: int | None = None,
        user: str | int | None = None,
    ) -> ExecResult:
        given = {**self._persistent_env, **(env or {})}
        mine = {name: os.environ[name] for name in KEPT if name in os.environ}
        process = await asyncio.create_subprocess_exec(
            "bash",
            "-c",
            self.inside(command),
            cwd=self.inside(cwd) if cwd else self.root / "app",
            env={
                **mine,
                "HOME": f"{self.root}/root",
                "PATH": f"{self.root}/usr/local/bin:{mine.get('PATH', '')}",
                **{name: self.inside(value) for name, value in given.items()},
            },
            stdin=asyncio.subprocess.DEVNULL,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
            start_new_session=True,
        )
        try:
            out, err = await asyncio.wait_for(process.communicate(), timeout_sec)
        except (TimeoutError, asyncio.CancelledError):
            # The whole group: a container that is stopped leaves no process behind.
            os.killpg(process.pid, signal.SIGKILL)
            await process.wait()
            raise
        return ExecResult(
            stdout=out.decode(errors="replace"),
            stderr=err.decode(errors="replace"),
            return_code=process.returncode or 0,
        )

    @override
    async def upload_file(self, source_path: Path | str, target_path: str) -> None:
        _copy(source_path, self.inside(target_path))
        self._translate_scripts(Path(self.inside(target_path)))

    @override
    async def upload_dir(self, source_dir: Path | str, target_dir: str) -> None:
        _copy(source_dir, self.inside(target_dir))
        self._translate_scripts(Path(self.inside(target_dir)))

    def _translate_scripts(self, target: Path) -> None:
        for script in [target, *target.rglob("*")] if target.is_dir() else [target]:
            if script.suffix == ".sh":
                script.write_text(self.inside(script.read_text()))

    @override
    async def download_file(self, source_path: str, target_path: Path | str) -> None:
        _copy(self.inside(source_path), target_path)

    @override
    async def download_dir(self, source_dir: str, target_dir: Path | str) -> None:
        _copy(self.inside(source_dir), target_dir)


def _copy(source: Any, target: Any) -> None:
    source, target = Path(source), Path(target)
    target.parent.mkdir(parents=True, exist_ok=True)
    if source.is_dir():
        shutil.copytree(source, target, dirs_exist_ok=True)
    else:
        shutil.copy2(source, target)
