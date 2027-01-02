"""Persistent profiles, scripts, and preferences (file-backed)."""

from __future__ import annotations

import base64
import hashlib
import json
import os
import secrets
import uuid
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from .device import DefaultDevice, DeviceRecord
from .paths import EnsureDirs


def _Xor(Data: bytes, Key: bytes) -> bytes:
    return bytes(B ^ Key[I % len(Key)] for I, B in enumerate(Data))


def MachineKey() -> bytes:
    Seed = f"{os.getuid() if hasattr(os, 'getuid') else 0}:{Path.home()}:androve-cli"
    return hashlib.sha256(Seed.encode()).digest()


def Seal(Plain: str) -> str:
    if not Plain:
        return ""
    Raw = Plain.encode("utf-8")
    Nonce = secrets.token_bytes(16)
    Key = hashlib.sha256(MachineKey() + Nonce).digest()
    return base64.urlsafe_b64encode(Nonce + _Xor(Raw, Key)).decode("ascii")


def Open(Blob: str) -> str:
    if not Blob:
        return ""
    try:
        Raw = base64.urlsafe_b64decode(Blob.encode("ascii"))
        Nonce, Body = Raw[:16], Raw[16:]
        Key = hashlib.sha256(MachineKey() + Nonce).digest()
        return _Xor(Body, Key).decode("utf-8")
    except Exception:
        return ""


@dataclass
class ProxyRecord:
    Scheme: str = "socks5"
    Host: str = ""
    Port: int = 0
    User: str = ""
    Password: str = ""

    def IsEmpty(self) -> bool:
        return not self.Host or self.Port <= 0

    def FileText(self) -> str:
        Auth = ""
        if self.User:
            Auth = f"{self.User}:{self.Password}@"
        return f"{self.Scheme}://{Auth}{self.Host}:{self.Port}\n"

    def ToDict(self) -> dict:
        return {
            "scheme": self.Scheme,
            "host": self.Host,
            "port": self.Port,
            "user": self.User,
            "password": Seal(self.Password) if self.Password else "",
        }

    @staticmethod
    def FromDict(Data: dict | None) -> "ProxyRecord":
        Data = Data or {}
        Password = str(Data.get("password") or "")
        if Password and not Password.startswith("plain:"):
            Password = Open(Password)
        elif Password.startswith("plain:"):
            Password = Password[6:]
        return ProxyRecord(
            Scheme=str(Data.get("scheme") or "socks5"),
            Host=str(Data.get("host") or ""),
            Port=int(Data.get("port") or 0),
            User=str(Data.get("user") or ""),
            Password=Password,
        )


@dataclass
class AccountRecord:
    Id: str
    Label: str
    UserId: int = 0
    UserName: str = ""
    HasCookie: bool = False
    Proxy: ProxyRecord = field(default_factory=ProxyRecord)
    LuaMemoryMib: int = 64
    Physics: bool = True
    Lightweight: bool = False
    ProxyMode: str = "manual"  # manual | dynamic | direct
    LastPlaceId: int = 0
    LastJobId: str = ""
    LastPrivate: str = ""
    LastSeconds: int = 3600
    AutoRejoin: bool = True
    Device: DeviceRecord = field(default_factory=DefaultDevice)

    def ToDict(self) -> dict:
        return {
            "id": self.Id,
            "label": self.Label,
            "user_id": self.UserId,
            "user_name": self.UserName,
            "has_cookie": self.HasCookie,
            "proxy": self.Proxy.ToDict(),
            "lua_memory_mib": self.LuaMemoryMib,
            "physics": self.Physics,
            "lightweight": self.Lightweight,
            "proxy_mode": self.ProxyMode,
            "last_place_id": self.LastPlaceId,
            "last_job_id": self.LastJobId,
            "last_private": self.LastPrivate,
            "last_seconds": self.LastSeconds,
            "auto_rejoin": self.AutoRejoin,
            "device": self.Device.ToDict(),
        }

    @staticmethod
    def FromDict(Data: dict) -> "AccountRecord":
        return AccountRecord(
            Id=str(Data.get("id") or uuid.uuid4()),
            Label=str(Data.get("label") or "profile"),
            UserId=int(Data.get("user_id") or 0),
            UserName=str(Data.get("user_name") or ""),
            HasCookie=bool(Data.get("has_cookie")),
            Proxy=ProxyRecord.FromDict(Data.get("proxy")),
            LuaMemoryMib=int(Data.get("lua_memory_mib") or 64),
            Physics=bool(Data.get("physics", True)),
            Lightweight=bool(Data.get("lightweight", False)),
            ProxyMode=str(Data.get("proxy_mode") or "manual"),
            LastPlaceId=int(Data.get("last_place_id") or 0),
            LastJobId=str(Data.get("last_job_id") or ""),
            LastPrivate=str(Data.get("last_private") or ""),
            LastSeconds=int(Data.get("last_seconds") or 3600),
            AutoRejoin=bool(Data.get("auto_rejoin", True)),
            Device=DeviceRecord.FromDict(Data.get("device")),
        )


@dataclass
class AccountSecret:
    Record: AccountRecord
    Cookie: str


@dataclass
class ScriptRecord:
    Id: str
    Name: str
    Autoexec: bool = False

    def ToDict(self) -> dict:
        return {"id": self.Id, "name": self.Name, "autoexec": self.Autoexec}

    @staticmethod
    def FromDict(Data: dict) -> "ScriptRecord":
        return ScriptRecord(
            Id=str(Data.get("id") or uuid.uuid4()),
            Name=str(Data.get("name") or "script"),
            Autoexec=bool(Data.get("autoexec", False)),
        )


class Store:
    def __init__(self) -> None:
        self.Root = EnsureDirs()
        self.IndexPath = self.Root / "accounts" / "index.json"
        self.ScriptsIndex = self.Root / "scripts" / "index.json"
        self.PrefsPath = self.Root / "prefs.json"

    def ListAccounts(self) -> list[AccountRecord]:
        if not self.IndexPath.is_file():
            return []
        try:
            Array = json.loads(self.IndexPath.read_text(encoding="utf-8"))
            return [AccountRecord.FromDict(Item) for Item in Array]
        except Exception:
            return []

    def SaveIndex(self, Rows: list[AccountRecord]) -> None:
        self.IndexPath.parent.mkdir(parents=True, exist_ok=True)
        self.IndexPath.write_text(
            json.dumps([Row.ToDict() for Row in Rows], indent=2),
            encoding="utf-8",
        )

    def SecretPath(self, Id: str) -> Path:
        return self.Root / "accounts" / f"{Id}.secret"

    def SaveAccount(
        self,
        Id: str | None,
        Label: str,
        Cookie: str | None,
        Proxy: ProxyRecord,
        LuaMemoryMib: int,
        Physics: bool,
        Lightweight: bool,
        Device: DeviceRecord | None = None,
        ProxyMode: str = "manual",
    ) -> AccountRecord:
        Rows = self.ListAccounts()
        Existing = next((R for R in Rows if R.Id == Id), None) if Id else None
        NewId = Id or str(uuid.uuid4())
        Record = AccountRecord(
            Id=NewId,
            Label=Label or "profile",
            UserId=Existing.UserId if Existing else 0,
            UserName=Existing.UserName if Existing else "",
            HasCookie=bool(Cookie) if Cookie is not None else (Existing.HasCookie if Existing else False),
            Proxy=Proxy,
            LuaMemoryMib=max(8, min(512, LuaMemoryMib)),
            Physics=Physics,
            Lightweight=Lightweight,
            ProxyMode=ProxyMode if ProxyMode in ("manual", "dynamic", "direct") else "manual",
            LastPlaceId=Existing.LastPlaceId if Existing else 0,
            LastJobId=Existing.LastJobId if Existing else "",
            LastPrivate=Existing.LastPrivate if Existing else "",
            LastSeconds=Existing.LastSeconds if Existing else 3600,
            AutoRejoin=Existing.AutoRejoin if Existing else True,
            Device=Device or (Existing.Device if Existing else DefaultDevice()),
        )
        if Cookie is not None:
            if Cookie.strip():
                self.SecretPath(NewId).write_text(Seal(Cookie.strip()), encoding="utf-8")
                Record.HasCookie = True
            else:
                if self.SecretPath(NewId).is_file():
                    self.SecretPath(NewId).unlink()
                Record.HasCookie = False
        Next = [Record if R.Id == NewId else R for R in Rows]
        if not any(R.Id == NewId for R in Rows):
            Next.append(Record)
        self.SaveIndex(Next)
        return Record

    def LoadSecret(self, Id: str) -> AccountSecret | None:
        Rows = self.ListAccounts()
        Record = next((R for R in Rows if R.Id == Id), None)
        if Record is None:
            return None
        Cookie = ""
        PathItem = self.SecretPath(Id)
        if PathItem.is_file():
            Cookie = Open(PathItem.read_text(encoding="utf-8").strip())
        return AccountSecret(Record=Record, Cookie=Cookie)

    def DeleteAccount(self, Id: str) -> None:
        PathItem = self.SecretPath(Id)
        if PathItem.is_file():
            PathItem.unlink()
        self.SaveIndex([R for R in self.ListAccounts() if R.Id != Id])

    def RememberLaunch(self, Id: str, PlaceId: int, JobId: str, Private: str, Seconds: int, AutoRejoin: bool) -> None:
        Rows = []
        for Record in self.ListAccounts():
            if Record.Id == Id:
                Record.LastPlaceId = PlaceId
                Record.LastJobId = JobId
                Record.LastPrivate = Private
                Record.LastSeconds = max(1, min(2592000, Seconds))
                Record.AutoRejoin = AutoRejoin
            Rows.append(Record)
        self.SaveIndex(Rows)

    def RememberIdentity(self, Id: str, UserId: int, UserName: str) -> None:
        Rows = []
        for Record in self.ListAccounts():
            if Record.Id == Id:
                Record.UserId = UserId
                Record.UserName = UserName
            Rows.append(Record)
        self.SaveIndex(Rows)

    def ListScripts(self) -> list[ScriptRecord]:
        if not self.ScriptsIndex.is_file():
            return []
        try:
            Array = json.loads(self.ScriptsIndex.read_text(encoding="utf-8"))
            return [ScriptRecord.FromDict(Item) for Item in Array]
        except Exception:
            return []

    def SaveScriptsIndex(self, Rows: list[ScriptRecord]) -> None:
        self.ScriptsIndex.parent.mkdir(parents=True, exist_ok=True)
        self.ScriptsIndex.write_text(
            json.dumps([R.ToDict() for R in Rows], indent=2),
            encoding="utf-8",
        )

    def ScriptPath(self, Id: str) -> Path:
        return self.Root / "scripts" / f"{Id}.luau"

    def SaveScript(self, Id: str | None, Name: str, Source: str, Autoexec: bool = False) -> ScriptRecord:
        Rows = self.ListScripts()
        NewId = Id or str(uuid.uuid4())
        Record = ScriptRecord(Id=NewId, Name=Name or "script", Autoexec=Autoexec)
        self.ScriptPath(NewId).write_text(Source, encoding="utf-8")
        Next = [Record if R.Id == NewId else R for R in Rows]
        if not any(R.Id == NewId for R in Rows):
            Next.append(Record)
        self.SaveScriptsIndex(Next)
        return Record

    def ReadScript(self, Id: str) -> str:
        PathItem = self.ScriptPath(Id)
        if not PathItem.is_file():
            return ""
        return PathItem.read_text(encoding="utf-8")

    def DeleteScript(self, Id: str) -> None:
        PathItem = self.ScriptPath(Id)
        if PathItem.is_file():
            PathItem.unlink()
        self.SaveScriptsIndex([R for R in self.ListScripts() if R.Id != Id])

    def AutoexecSources(self) -> list[tuple[ScriptRecord, str]]:
        Out = []
        for Record in self.ListScripts():
            if not Record.Autoexec:
                continue
            Source = self.ReadScript(Record.Id)
            if Source.strip():
                Out.append((Record, Source))
        return Out

    def Prefs(self) -> dict[str, Any]:
        if not self.PrefsPath.is_file():
            return {
                "language": "system",
                "home_place_id": 0,
                "home_job_id": "",
                "home_private": "",
                "home_seconds": 3600,
                "max_profiles_per_vpn": 3,
                "safe_stop_minutes": 30,
            }
        try:
            return json.loads(self.PrefsPath.read_text(encoding="utf-8"))
        except Exception:
            return {}

    def SetPrefs(self, **Kw: Any) -> None:
        Data = self.Prefs()
        Data.update(Kw)
        self.PrefsPath.write_text(json.dumps(Data, indent=2), encoding="utf-8")

    def AppendLog(self, Id: str, Line: str) -> None:
        PathItem = self.Root / "logs" / f"{Id}.log"
        PathItem.parent.mkdir(parents=True, exist_ok=True)
        with PathItem.open("a", encoding="utf-8") as Handle:
            Handle.write(Line if Line.endswith("\n") else Line + "\n")
