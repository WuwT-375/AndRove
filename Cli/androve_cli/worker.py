"""Session worker process: JSON lines on stdin/stdout."""

from __future__ import annotations

import json
import os
import subprocess
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

from .device import ApplyEnv
from .paths import DataRoot, EnsureDirs, WorkerBinary
from .script_api import Source as ScriptPrelude
from .store import AccountSecret
from .vpn_pool import Pool as VpnPool


@dataclass
class LaunchOptions:
    PlaceId: int = 0
    JobId: str = ""
    PrivateLink: str = ""
    Sandbox: bool = False
    Seconds: int = 3600
    LuaMemoryMib: int = 64
    Physics: bool = True
    Lightweight: bool = False
    Afk: bool = False
    AfkFps: int | None = None
    JoinOnly: bool = False
    SaveGameDir: str = ""
    PurchasesJson: str = ""
    ProxyCheckOnly: bool = False
    AutoRejoin: bool = True


@dataclass
class LiveSession:
    Id: str
    Secret: AccountSecret
    Options: LaunchOptions
    Summary: str = "starting"
    Ready: bool = False
    Log: list[str] = field(default_factory=list)
    Process: "SessionProcess | None" = None
    Generation: int = 0


class SessionProcess:
    def __init__(
        self,
        Secret: AccountSecret,
        Options: LaunchOptions,
        OnFrame: Callable[[dict], None],
        OnExit: Callable[[int], None],
    ) -> None:
        self.Secret = Secret
        self.Options = Options
        self.OnFrame = OnFrame
        self.OnExit = OnExit
        self.Process: subprocess.Popen | None = None
        self.Stopped = False
        self.LastError = ""
        self._LiveId = 1
        self._CookieFile: Path | None = None
        self._ProxyFile: Path | None = None
        self._Lock = threading.Lock()

    def Start(self) -> None:
        Binary = WorkerBinary()
        if not Binary.is_file():
            self.LastError = f"Worker binary not found: {Binary}"
            self.OnFrame({"kind": "error", "message": self.LastError})
            self.OnExit(127)
            return
        Root = EnsureDirs()
        Handoff = Root / "handoff"
        Handoff.mkdir(parents=True, exist_ok=True)
        Command: list[str] = [
            str(Binary),
            "--worker",
            "--seconds",
            str(max(1, min(2592000, self.Options.Seconds))),
            "--lua-memory-mib",
            str(max(8, min(512, self.Options.LuaMemoryMib))),
        ]
        if self.Options.ProxyCheckOnly:
            Command.append("--proxy-check")
        elif self.Options.Sandbox:
            Command.append("--offline")
        elif self.Options.PrivateLink.strip():
            Command.extend(["--private-link", self.Options.PrivateLink.strip()])
        else:
            if self.Options.PlaceId <= 0:
                self.LastError = "Nothing to join: set a place id first"
                self.OnFrame({"kind": "error", "message": self.LastError})
                self.OnExit(2)
                return
            Command.extend(["--place-id", str(self.Options.PlaceId)])
            if self.Options.JobId.strip():
                Command.extend(["--job-id", self.Options.JobId.strip()])
        if self.Options.JoinOnly and not self.Options.ProxyCheckOnly and not self.Options.Sandbox:
            Command.append("--join-only")
        if not self.Options.Sandbox and not self.Options.ProxyCheckOnly:
            if not self.Secret.Cookie:
                self.LastError = "Profile has no credential"
                self.OnFrame({"kind": "error", "message": self.LastError})
                self.OnExit(2)
                return
            Cookie = Handoff / f"{self.Secret.Record.Id}.cookie"
            Cookie.write_text(self.Secret.Cookie, encoding="utf-8")
            try:
                os.chmod(Cookie, 0o600)
            except OSError:
                pass
            self._CookieFile = Cookie
            Command.extend(["--credential-file", str(Cookie)])
        if not self.Options.Physics:
            Command.append("--no-physics")
        if self.Options.Lightweight:
            Command.append("--lightweight")
        if self.Options.Afk:
            Command.append("--afk")
        if self.Options.AfkFps is not None:
            Command.extend(["--afk-fps", str(max(2, min(30, self.Options.AfkFps)))])
        if self.Options.SaveGameDir and not self.Options.JoinOnly and not self.Options.ProxyCheckOnly:
            Command.extend(["--save-game", self.Options.SaveGameDir])
        if self.Options.PurchasesJson and not self.Options.JoinOnly and not self.Options.ProxyCheckOnly:
            Command.extend(["--purchases", self.Options.PurchasesJson])
        Mode = getattr(self.Secret.Record, "ProxyMode", "manual") or "manual"
        if Mode == "dynamic" and self.Secret.Record.Proxy.IsEmpty():
            self.LastError = "Dynamic proxy required but none assigned — refusing start (no real-IP fallback)"
            self.OnFrame({"kind": "error", "message": self.LastError})
            self.OnExit(3)
            return
        if Mode != "direct" and not self.Secret.Record.Proxy.IsEmpty():
            Proxy = Handoff / f"{self.Secret.Record.Id}.proxy"
            Proxy.write_text(self.Secret.Record.Proxy.FileText(), encoding="utf-8")
            try:
                os.chmod(Proxy, 0o600)
            except OSError:
                pass
            self._ProxyFile = Proxy
            Command.extend(["--proxy-file", str(Proxy)])

        Env = os.environ.copy()
        Env["ROVE_TOLERATE_UNKNOWN_SETS"] = "1"
        Env["ROVE_PROXY_ALLOW_PRIVATE"] = "1"
        Env["RUST_MIN_STACK"] = str(16 * 1024 * 1024)
        if self._ProxyFile is not None:
            Env["ROVE_PROXY_REQUIRED"] = "1"
            Url = self.Secret.Record.Proxy.FileText().strip().splitlines()[0]
            Env["HTTPS_PROXY"] = Url
            Env["HTTP_PROXY"] = Url
            Env["ALL_PROXY"] = Url
            Env["https_proxy"] = Url
            Env["http_proxy"] = Url
            Env["all_proxy"] = Url
        Data = DataRoot()
        if Data is not None:
            Env["ROVE_DATA_ROOT"] = str(Data)
        ApplyEnv(Env, self.Secret.Record.Device)

        try:
            self.Process = subprocess.Popen(
                Command,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                env=Env,
                text=True,
                bufsize=1,
            )
        except Exception as Error:
            self.LastError = str(Error)
            self.OnFrame({"kind": "error", "message": self.LastError})
            self.OnExit(127)
            return

        threading.Thread(target=self._ReadOut, daemon=True).start()
        threading.Thread(target=self._ReadErr, daemon=True).start()
        threading.Thread(target=self._Wait, daemon=True).start()

    def _ReadOut(self) -> None:
        Stream = self.Process.stdout if self.Process else None
        if Stream is None:
            return
        for Line in Stream:
            Line = Line.strip()
            if not Line:
                continue
            try:
                Frame = json.loads(Line)
            except Exception:
                Frame = {"kind": "notice", "message": Line}
            self.OnFrame(Frame)

    def _ReadErr(self) -> None:
        Stream = self.Process.stderr if self.Process else None
        if Stream is None:
            return
        for Line in Stream:
            Line = Line.strip()
            if Line:
                self.OnFrame({"kind": "notice", "message": Line})

    def _Wait(self) -> None:
        Code = -1
        if self.Process is not None:
            Code = self.Process.wait()
        self._Wipe()
        self.OnExit(Code)

    def _Wipe(self) -> None:
        for PathItem in (self._CookieFile, self._ProxyFile):
            if PathItem is not None and PathItem.is_file():
                try:
                    PathItem.unlink()
                except OSError:
                    pass

    def Send(self, Object: dict) -> None:
        if self.Process is None or self.Process.stdin is None:
            return
        with self._Lock:
            try:
                self.Process.stdin.write(json.dumps(Object) + "\n")
                self.Process.stdin.flush()
            except Exception:
                pass

    def Execute(self, Source: str) -> None:
        self.Send({"op": "execute", "source": ScriptPrelude + "\n" + Source})

    def Live(self, Action: str, Args: dict | None = None) -> int:
        Id = self._LiveId
        self._LiveId += 1
        self.Send({"op": "live", "id": Id, "action": Action, "args": Args or {}})
        return Id

    def RequestWorld(self) -> None:
        self.Live("world.snapshot", {})
        self.Live("world.map", {"radius": 400, "max_parts": 2000})
        self.Live("world.roster", {})
        self.Live("world.subscribe", {"hz": 20, "seconds": 55})

    def Leave(self) -> None:
        if self.Stopped:
            return
        self.Stopped = True
        try:
            self.Send({"op": "leave"})
        except Exception:
            pass
        if self.Process is not None:
            try:
                self.Process.terminate()
            except Exception:
                pass
            try:
                self.Process.wait(timeout=3)
            except Exception:
                try:
                    self.Process.kill()
                except Exception:
                    pass


class SessionHub:
    def __init__(self, Store) -> None:
        self.Store = Store
        self.Clients: dict[str, LiveSession] = {}
        self._Lock = threading.Lock()

    def Running(self) -> list[LiveSession]:
        return list(self.Clients.values())

    def Current(self, Id: str) -> LiveSession | None:
        return self.Clients.get(Id)

    def Open(self, Secret: AccountSecret, Options: LaunchOptions, MaxPerVpn: int = 3) -> LiveSession:
        with self._Lock:
            Old = self.Clients.get(Secret.Record.Id)
            if Old and Old.Process:
                Old.Process.Leave()
            Gen = (Old.Generation + 1) if Old else 1
            # Dynamic proxy: assign a VPN endpoint, spread across providers
            UseSecret = Secret
            Mode = getattr(Secret.Record, "ProxyMode", "manual") or "manual"
            if Mode == "dynamic":
                Proxy = VpnPool.Assign(Secret.Record.Id, MaxPerVpn=MaxPerVpn)
                if Proxy is None:
                    raise RuntimeError("No proxy capacity for dynamic mode — profile not started (real IP blocked)")
                from dataclasses import replace
                from .store import AccountRecord, AccountSecret as AccSec
                Rec = Secret.Record
                # AccountRecord is a dataclass — rebuild with proxy
                Rec2 = AccountRecord(
                    Id=Rec.Id, Label=Rec.Label, UserId=Rec.UserId, UserName=Rec.UserName,
                    HasCookie=Rec.HasCookie, Proxy=Proxy, LuaMemoryMib=Rec.LuaMemoryMib,
                    Physics=Rec.Physics, Lightweight=Rec.Lightweight, ProxyMode=Rec.ProxyMode,
                    LastPlaceId=Rec.LastPlaceId, LastJobId=Rec.LastJobId, LastPrivate=Rec.LastPrivate,
                    LastSeconds=Rec.LastSeconds, AutoRejoin=Rec.AutoRejoin, Device=Rec.Device,
                )
                UseSecret = AccSec(Record=Rec2, Cookie=Secret.Cookie)
            elif Mode == "direct":
                from .store import AccountRecord, AccountSecret as AccSec, ProxyRecord
                Rec = Secret.Record
                Rec2 = AccountRecord(
                    Id=Rec.Id, Label=Rec.Label, UserId=Rec.UserId, UserName=Rec.UserName,
                    HasCookie=Rec.HasCookie, Proxy=ProxyRecord(), LuaMemoryMib=Rec.LuaMemoryMib,
                    Physics=Rec.Physics, Lightweight=Rec.Lightweight, ProxyMode=Rec.ProxyMode,
                    LastPlaceId=Rec.LastPlaceId, LastJobId=Rec.LastJobId, LastPrivate=Rec.LastPrivate,
                    LastSeconds=Rec.LastSeconds, AutoRejoin=Rec.AutoRejoin, Device=Rec.Device,
                )
                UseSecret = AccSec(Record=Rec2, Cookie=Secret.Cookie)
            Live = LiveSession(
                Id=Secret.Record.Id,
                Secret=UseSecret,
                Options=Options,
                Summary="starting",
                Generation=Gen,
            )
            Process = SessionProcess(
                UseSecret,
                Options,
                OnFrame=lambda Frame, L=Live: self._Note(L, Frame),
                OnExit=lambda Code, L=Live: self._Exit(L, Code),
            )
            Live.Process = Process
            self.Clients[Secret.Record.Id] = Live
            Process.Start()
            return Live

    def Leave(self, Id: str) -> None:
        Live = self.Clients.get(Id)
        if Live and Live.Process:
            Live.Process.Leave()

    def StopAll(self) -> None:
        for Id in list(self.Clients.keys()):
            self.Leave(Id)

    def SafeStopAll(self, WindowSeconds: int) -> None:
        """Leave one profile at a time at random offsets inside the window."""
        import random
        import threading
        import time
        Ids = list(self.Clients.keys())
        if not Ids:
            return
        WindowSeconds = max(1, WindowSeconds)
        Delays = sorted(random.uniform(0, WindowSeconds) for _ in Ids)
        random.shuffle(Ids)

        def Worker() -> None:
            Start = time.time()
            for Id, Delay in zip(Ids, Delays):
                Wait = Delay - (time.time() - Start)
                if Wait > 0:
                    time.sleep(Wait)
                self.Leave(Id)

        threading.Thread(target=Worker, daemon=True).start()

    def Execute(self, Id: str, Source: str) -> str:
        Live = self.Clients.get(Id)
        if Live is None or Live.Process is None:
            return "not running"
        if not Live.Ready:
            return "not ready"
        Live.Process.Execute(Source)
        return "sent"

    def ExecuteAll(self, Source: str) -> list[str]:
        Notes = []
        for Live in self.Running():
            Notes.append(f"{Live.Secret.Record.Label}: {self.Execute(Live.Id, Source)}")
        return Notes

    def _Note(self, Live: LiveSession, Frame: dict) -> None:
        if Live.Id not in self.Clients or self.Clients[Live.Id].Generation != Live.Generation:
            return
        Kind = str(Frame.get("kind") or "")
        if Kind == "telemetry":
            Data = Frame.get("data") or {}
            if Data.get("luau_ready") is True and not Live.Ready:
                Live.Ready = True
                Live.Summary = "ready"
                if Live.Process and not Live.Options.JoinOnly and not Live.Options.ProxyCheckOnly:
                    Live.Process.RequestWorld()
                    for Record, Source in self.Store.AutoexecSources():
                        Live.Process.Execute(Source)
                        self._Log(Live, f"autoexec {Record.Name}")
            Account = str(Data.get("account") or "")
            if Account and ":" in Account:
                Parts = Account.split(":", 1)
                try:
                    self.Store.RememberIdentity(Live.Id, int(Parts[0]), Parts[1])
                except Exception:
                    pass
            Phase = Data.get("phase") or Data.get("load_stage")
            if Phase:
                Live.Summary = str(Phase)
        if Kind == "joined":
            Live.Summary = f"joined {Frame.get('place_id', '')}"
            Name = str(Frame.get("user_name") or "")
            Uid = int(Frame.get("user_id") or 0)
            if Uid:
                self.Store.RememberIdentity(Live.Id, Uid, Name)
        if Kind == "finished":
            Live.Summary = "finished"
            Live.Ready = False
        if Kind in ("error", "notice"):
            Msg = str(Frame.get("message") or "")
            if Msg:
                self._Log(Live, Msg)
        if Kind == "runtime":
            Reply = Frame.get("reply")
            Text = ""
            if isinstance(Reply, dict):
                Text = str(Reply.get("output") or Reply.get("text") or Reply.get("error") or "")
            elif Reply is not None:
                Text = str(Reply)
            if Text:
                self._Log(Live, Text)
        if Kind == "live_reply" and Frame.get("ok"):
            Data = Frame.get("data") or {}
            Me = Data.get("me")
            if isinstance(Me, dict):
                Pos = Me.get("pos")
                Live.Summary = f"you {Me.get('name', '')} @ {Pos}"
        Line = self._FrameLine(Frame)
        if Line:
            self._Log(Live, Line)

    def _Exit(self, Live: LiveSession, Code: int) -> None:
        if Live.Id not in self.Clients or self.Clients[Live.Id].Generation != Live.Generation:
            return
        self._Log(Live, f"worker exit {Code}")
        Live.Summary = f"exit {Code}"
        Live.Ready = False
        VpnPool.Release(Live.Id)
        self.Clients.pop(Live.Id, None)

    def _Log(self, Live: LiveSession, Line: str) -> None:
        Live.Log.append(Line)
        if len(Live.Log) > 400:
            Live.Log = Live.Log[-300:]
        self.Store.AppendLog(Live.Id, Line)

    def _FrameLine(self, Frame: dict) -> str:
        Kind = str(Frame.get("kind") or "")
        if Kind == "notice":
            return str(Frame.get("message") or "")
        if Kind == "error":
            return "error " + str(Frame.get("message") or "")
        if Kind == "joined":
            return f"joined place {Frame.get('place_id')} as {Frame.get('user_name')}"
        return ""


def Search(Query: str) -> tuple[list[tuple[int, str, str, str]], str | None]:
    Binary = WorkerBinary()
    if not Binary.is_file():
        return [], f"Worker binary not found: {Binary}"
    try:
        Proc = subprocess.run(
            [str(Binary), "--search", Query],
            capture_output=True,
            text=True,
            timeout=60,
        )
    except Exception as Error:
        return [], str(Error)
    if Proc.returncode != 0:
        Msg = (Proc.stderr or Proc.stdout or f"exit {Proc.returncode}").strip()
        return [], Msg
    Rows: list[tuple[int, str, str, str]] = []
    for Line in Proc.stdout.splitlines():
        Parts = Line.split("\t")
        if len(Parts) < 4:
            continue
        try:
            Place = int(Parts[0])
        except ValueError:
            continue
        Playing = Parts[2].removesuffix(" playing").strip()
        Rows.append((Place, Parts[1], Playing, Parts[3]))
    return Rows, None
