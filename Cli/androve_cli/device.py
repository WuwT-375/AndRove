"""Host identity fields passed to the session worker via environment."""

from __future__ import annotations

import hashlib
import platform
import uuid
from dataclasses import dataclass, field


def Digest(Text: str) -> str:
    return hashlib.sha256(Text.encode("utf-8")).hexdigest().upper()


def Ascii(Text: str, Limit: int) -> str:
    Clean = "".join(Ch for Ch in Text.strip() if 32 <= ord(Ch) <= 126)
    return Clean[:Limit]


@dataclass
class DeviceRecord:
    Preset: str = "linux"
    UserAgent: str = ""
    OsPlatform: str = ""
    OsName: str = ""
    Fingerprint: str = ""

    def ToDict(self) -> dict:
        return {
            "preset": self.Preset,
            "user_agent": self.UserAgent,
            "os_platform": self.OsPlatform,
            "os_name": self.OsName,
            "fingerprint": self.Fingerprint,
        }

    @staticmethod
    def FromDict(Data: dict | None) -> "DeviceRecord":
        Data = Data or {}
        return DeviceRecord(
            Preset=str(Data.get("preset") or "linux"),
            UserAgent=str(Data.get("user_agent") or ""),
            OsPlatform=str(Data.get("os_platform") or ""),
            OsName=str(Data.get("os_name") or ""),
            Fingerprint=str(Data.get("fingerprint") or ""),
        )


def DefaultDevice() -> DeviceRecord:
    System = platform.system()
    Release = platform.release()
    Machine = platform.machine()
    Name = f"{System} {Release} {Machine}".strip()[:64]
    HostId = str(uuid.getnode())
    return DeviceRecord(
        Preset="linux" if System == "Linux" else "custom",
        UserAgent="",
        OsPlatform=System or "Linux",
        OsName=Name,
        Fingerprint=Digest(HostId),
    )


def ApplyEnv(Env: dict, Device: DeviceRecord) -> None:
    Preset = Device.Preset or "linux"
    if Device.UserAgent:
        Env["ROVE_USER_AGENT"] = Ascii(Device.UserAgent, 240)
    elif Preset != "custom":
        Prefix = {
            "windows": "Roblox/WinInet",
            "macos": "Roblox/Darwin",
            "phone": "Roblox/Android",
            "linux": "Roblox/Linux",
        }.get(Preset, "Roblox/Linux")
        Channel = {
            "windows": "WindowsPlayer",
            "macos": "MacPlayer",
            "phone": "Android",
            "linux": "LinuxPlayer",
        }.get(Preset, "LinuxPlayer")
        Env["ROVE_UA_PREFIX"] = Prefix
        Env["ROVE_VERSION_CHANNEL"] = Channel
    if Device.OsPlatform:
        Env["ROVE_OS_PLATFORM"] = Ascii(Device.OsPlatform, 32)
    if Device.OsName:
        Env["ROVE_OS_NAME"] = Ascii(Device.OsName, 64)
    Finger = Device.Fingerprint.strip()
    if Finger:
        if len(Finger) == 64 and all(Ch in "0123456789abcdefABCDEF" for Ch in Finger):
            Safe = Finger.upper()
        else:
            Safe = Digest(Finger)
        Env["ROVE_FINGERPRINT"] = Safe
        Env["ROVE_USER_IDENTIFIER"] = Digest(f"user:{Finger}")
