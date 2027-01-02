"""Dynamic VPN/proxy pool using real endpoints extracted from extension code."""

from __future__ import annotations

import json
import random
import re
import ssl
import threading
import time
import urllib.parse
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path

from .paths import EnsureDirs
from .store import ProxyRecord

SslCtx = ssl.create_default_context()
SslLoose = ssl._create_unverified_context()


@dataclass
class VpnEndpoint:
    Host: str
    Port: int
    Scheme: str = "socks5"


@dataclass
class VpnProvider:
    Id: str
    Name: str
    Scheme: str
    Sources: list[dict]
    Endpoints: list[VpnEndpoint] = field(default_factory=list)
    LoadedAt: float = 0.0
    LastError: str = ""


class VpnPool:
    def __init__(self) -> None:
        self._Lock = threading.Lock()
        self._Providers: list[VpnProvider] = []
        self._Assign: dict[str, str] = {}
        self._LoadCatalog()

    def _CatalogPath(self) -> Path:
        Here = Path(__file__).resolve().parent / "data" / "vpn_catalog.json"
        if Here.is_file():
            return Here
        return EnsureDirs() / "vpn_catalog.json"

    def _LoadCatalog(self) -> None:
        PathItem = self._CatalogPath()
        if not PathItem.is_file():
            self._Providers = []
            return
        Data = json.loads(PathItem.read_text(encoding="utf-8"))
        self._Providers = [
            VpnProvider(
                Id=str(Item.get("id")),
                Name=str(Item.get("name")),
                Scheme=str(Item.get("scheme") or "socks5"),
                Sources=list(Item.get("sources") or []),
            )
            for Item in Data.get("providers") or []
        ]

    def ProviderNames(self) -> list[str]:
        return [P.Name for P in self._Providers]

    def ProviderCount(self) -> int:
        return len(self._Providers)

    def RemainingSlots(self, MaxPerVpn: int = 3) -> int:
        """How many more dynamic profiles can start at current assignment."""
        MaxPerVpn = max(1, min(50, MaxPerVpn))
        Total = 0
        with self._Lock:
            for Prov in self._Providers:
                if not Prov.Endpoints:
                    # try not to refresh all here; treat empty as 0 until Assign refreshes
                    continue
                Used = self._Count(Prov.Id)
                Total += max(0, MaxPerVpn - Used)
        return Total


    def _Count(self, ProviderId: str) -> int:
        return sum(1 for V in self._Assign.values() if V == ProviderId)

    def Release(self, ProfileId: str) -> None:
        with self._Lock:
            self._Assign.pop(ProfileId, None)

    def Assign(self, ProfileId: str, MaxPerVpn: int = 3) -> ProxyRecord | None:
        MaxPerVpn = max(1, min(50, MaxPerVpn))
        with self._Lock:
            if ProfileId in self._Assign:
                Pid = self._Assign[ProfileId]
                Prov = next((P for P in self._Providers if P.Id == Pid), None)
                if Prov:
                    Ep = self._PickEndpoint(Prov)
                    if Ep:
                        return self._ToProxy(Ep)
            Ranked = sorted(self._Providers, key=lambda P: (self._Count(P.Id), random.random()))
            for Prov in Ranked:
                if self._Count(Prov.Id) >= MaxPerVpn:
                    continue
                Ep = self._PickEndpoint(Prov)
                if not Ep:
                    continue
                self._Assign[ProfileId] = Prov.Id
                return self._ToProxy(Ep)
            for Prov in Ranked:
                if self._Count(Prov.Id) >= MaxPerVpn:
                    continue
                self._Refresh(Prov)
                if Prov.Endpoints and self._Count(Prov.Id) < MaxPerVpn:
                    self._Assign[ProfileId] = Prov.Id
                    return self._ToProxy(random.choice(Prov.Endpoints))
            return None

    def _ToProxy(self, Ep: VpnEndpoint) -> ProxyRecord:
        return ProxyRecord(Scheme=Ep.Scheme, Host=Ep.Host, Port=Ep.Port)

    def _PickEndpoint(self, Prov: VpnProvider) -> VpnEndpoint | None:
        if not Prov.Endpoints or time.time() - Prov.LoadedAt > 600:
            self._Refresh(Prov)
        if not Prov.Endpoints:
            return None
        return random.choice(Prov.Endpoints)

    def _Refresh(self, Prov: VpnProvider) -> None:
        Found: list[VpnEndpoint] = []
        Errors: list[str] = []
        for Source in Prov.Sources:
            try:
                Found.extend(self._Fetch(Source, Prov.Scheme))
            except Exception as Error:
                Errors.append(f"{Source.get('type')}:{Error}")
        Seen: set[tuple] = set()
        Clean: list[VpnEndpoint] = []
        for Ep in Found:
            Key = (Ep.Host, Ep.Port, Ep.Scheme)
            if Key in Seen:
                continue
            Seen.add(Key)
            Clean.append(Ep)
        Prov.Endpoints = Clean[:120]
        Prov.LoadedAt = time.time()
        Prov.LastError = "; ".join(Errors[:3]) if not Clean and Errors else ""

    def _Http(self, Url: str, Data: bytes | None = None, Headers: dict | None = None, LooseSsl: bool = False) -> str:
        H = {"User-Agent": "Mozilla/5.0 (X11; Linux x86_64) AndRoveCli/1.0", "Accept": "*/*"}
        if Headers:
            H.update(Headers)
        Req = urllib.request.Request(Url, data=Data, headers=H, method="POST" if Data is not None else "GET")
        Ctx = SslLoose if LooseSsl else SslCtx
        with urllib.request.urlopen(Req, timeout=18, context=Ctx) as Resp:
            return Resp.read().decode("utf-8", "ignore")

    def _Fetch(self, Source: dict, DefaultScheme: str) -> list[VpnEndpoint]:
        Kind = str(Source.get("type") or "text_lines")
        if Kind == "static":
            Out = []
            for Item in Source.get("entries") or []:
                Host = str(Item.get("host") or "")
                Port = int(Item.get("port") or 0)
                Scheme = str(Item.get("scheme") or DefaultScheme)
                if Host and Port > 0:
                    Out.append(VpnEndpoint(Host, Port, Scheme))
            return Out
        Url = str(Source.get("url") or "")
        if Kind == "browsec_servers":
            return self._ParseBrowsec(self._Http(Url), DefaultScheme)
        if Kind == "json_list":
            return self._ParseJsonList(self._Http(Url), Source, DefaultScheme)
        if Kind == "json_paths":
            return self._ParseJsonPaths(self._Http(Url), Source.get("paths") or [], DefaultScheme)
        if Kind == "hideme_config":
            return self._ParseHideme(self._Http(Url), DefaultScheme)
        if Kind == "stealthy_getproxy":
            Body = urllib.parse.urlencode({"type": "0", "secret": "NotSoSecret", "list": "1"}).encode()
            Text = self._Http(Url, Data=Body, Headers={"Content-Type": "application/x-www-form-urlencoded"})
            return self._ParseStealthy(Text, DefaultScheme)
        if Kind == "proxyma_list":
            Text = self._Http(Url, Headers={"Origin": "https://proxyma.space", "Referer": "https://proxyma.space/"})
            return self._ParseProxyma(Text, DefaultScheme)
        if Kind == "hmip_locations":
            return self._ParseHmip(self._Http(Url), DefaultScheme)
        if Kind == "veepn_index":
            return self._ParseVeepn(self._Http(Url), DefaultScheme)
        if Kind == "pango_plain":
            return self._ParseTextLines(self._Http(Url), DefaultScheme)
        if Kind == "pac":
            return self._ParsePac(self._Http(Url), DefaultScheme)
        try:
            Text = self._Http(Url, LooseSsl=True)
        except Exception:
            Text = self._Http(Url, LooseSsl=False)
        return self._ParseTextLines(Text, DefaultScheme)

    def _ParseBrowsec(self, Text: str, DefaultScheme: str) -> list[VpnEndpoint]:
        Data = json.loads(Text)
        Out: list[VpnEndpoint] = []
        for Info in (Data.get("countries") or {}).values():
            if not isinstance(Info, dict):
                continue
            for Key in ("servers", "free_servers"):
                for Item in Info.get(Key) or []:
                    if not isinstance(Item, dict):
                        continue
                    Host = str(Item.get("host") or "")
                    Port = int(Item.get("port") or 0)
                    if Host and Port > 0:
                        Out.append(VpnEndpoint(Host, Port, DefaultScheme))
        return Out

    def _ParseJsonList(self, Text: str, Source: dict, DefaultScheme: str) -> list[VpnEndpoint]:
        Data = json.loads(Text)
        if isinstance(Data, dict):
            Data = Data.get("proxies") or Data.get("data") or Data.get("list") or []
        HostKey = str(Source.get("host_key") or "server")
        PortKey = str(Source.get("port_key") or "port")
        Out: list[VpnEndpoint] = []
        for Item in Data if isinstance(Data, list) else []:
            if not isinstance(Item, dict) or Item.get("active") is False:
                continue
            Host = str(Item.get(HostKey) or Item.get("host") or Item.get("ip") or "")
            try:
                Port = int(Item.get(PortKey) or Item.get("port") or 0)
            except (TypeError, ValueError):
                continue
            if Host and Port > 0:
                Out.append(VpnEndpoint(Host, Port, DefaultScheme))
        return Out

    def _ParseJsonPaths(self, Text: str, Paths: list, DefaultScheme: str) -> list[VpnEndpoint]:
        try:
            Root = json.loads(Text)
        except Exception:
            return []
        Out: list[VpnEndpoint] = []

        def Walk(Node) -> None:
            if isinstance(Node, list):
                for Item in Node:
                    Walk(Item)
            elif isinstance(Node, dict):
                Host = Node.get("host") or Node.get("server") or Node.get("ip") or Node.get("hostname")
                Port = Node.get("port")
                if Host and Port:
                    try:
                        Out.append(VpnEndpoint(str(Host), int(Port), DefaultScheme))
                    except (TypeError, ValueError):
                        pass
                for Val in Node.values():
                    if isinstance(Val, (dict, list)):
                        Walk(Val)

        if Paths:
            for PathExpr in Paths:
                Node = Root
                Ok = True
                for Part in str(PathExpr).split("."):
                    if isinstance(Node, dict) and Part in Node:
                        Node = Node[Part]
                    else:
                        Ok = False
                        break
                if Ok:
                    Walk(Node)
        else:
            Walk(Root)
        return Out

    def _ParseHideme(self, Text: str, DefaultScheme: str) -> list[VpnEndpoint]:
        Data = json.loads(Text)
        Out: list[VpnEndpoint] = []
        for Item in Data if isinstance(Data, list) else []:
            if not isinstance(Item, dict):
                continue
            Host = str(Item.get("host") or "")
            Port = int(Item.get("port") or 0)
            if Host and Port > 0:
                Out.append(VpnEndpoint(Host, Port, "http" if Port == 18080 else DefaultScheme))
        return Out

    def _ParseStealthy(self, Text: str, DefaultScheme: str) -> list[VpnEndpoint]:
        Data = json.loads(Text)
        if isinstance(Data, dict):
            Data = Data.get("proxies") or Data.get("data") or []
        Out: list[VpnEndpoint] = []
        for Item in Data if isinstance(Data, list) else []:
            if not isinstance(Item, dict):
                continue
            Host = str(Item.get("host") or "").strip()
            try:
                Port = int(Item.get("port"))
            except (TypeError, ValueError):
                continue
            if Host and Port > 0:
                Out.append(VpnEndpoint(Host, Port, DefaultScheme))
        return Out

    def _ParseProxyma(self, Text: str, DefaultScheme: str) -> list[VpnEndpoint]:
        Data = json.loads(Text)
        if isinstance(Data, dict):
            Data = Data.get("proxies") or Data.get("data") or Data.get("countries") or []
        Out: list[VpnEndpoint] = []
        for Item in Data if isinstance(Data, list) else []:
            if not isinstance(Item, dict):
                continue
            if Item.get("status") in ("offline", "stopped"):
                continue
            Host = str(Item.get("host") or "proxyma.space")
            try:
                Port = int(Item.get("port") or 0)
            except (TypeError, ValueError):
                continue
            if Host and Port > 0:
                Out.append(VpnEndpoint(Host, Port, DefaultScheme))
        return Out

    def _ParseHmip(self, Text: str, DefaultScheme: str) -> list[VpnEndpoint]:
        try:
            return self._ParseJsonPaths(Text, [], DefaultScheme)
        except Exception:
            return self._ParseTextLines(Text, DefaultScheme)

    def _ParseVeepn(self, Text: str, DefaultScheme: str) -> list[VpnEndpoint]:
        Data = json.loads(Text)
        Domains = []
        if isinstance(Data, dict):
            Domains = list((Data.get("domains") or {}).get("free") or [])
            if Data.get("free"):
                Domains.append(Data["free"])
        Out: list[VpnEndpoint] = []
        for Domain in Domains:
            Host = str(Domain).replace("https://", "").replace("http://", "").split("/")[0]
            if Host:
                Out.append(VpnEndpoint(Host, 443, "http"))
                Out.append(VpnEndpoint(Host, 80, "http"))
        return Out

    def _ParsePac(self, Text: str, DefaultScheme: str) -> list[VpnEndpoint]:
        Out: list[VpnEndpoint] = []
        for M in re.finditer(r"PROXY\s+([a-zA-Z0-9.-]+):(\d+)", Text, re.I):
            Out.append(VpnEndpoint(M.group(1), int(M.group(2)), "http"))
        for M in re.finditer(r"SOCKS5?\s+([a-zA-Z0-9.-]+):(\d+)", Text, re.I):
            Out.append(VpnEndpoint(M.group(1), int(M.group(2)), "socks5"))
        return Out

    def _ParseTextLines(self, Text: str, DefaultScheme: str) -> list[VpnEndpoint]:
        Out: list[VpnEndpoint] = []
        for Line in Text.splitlines():
            Line = Line.strip()
            if not Line or Line.startswith("#"):
                continue
            Line = Line.split()[0]
            Scheme = DefaultScheme
            if "://" in Line:
                Scheme, Rest = Line.split("://", 1)
                Line = Rest.split("@")[-1]
                Scheme = Scheme.replace("socks5h", "socks5")
            if ":" not in Line:
                continue
            Host, PortS = Line.rsplit(":", 1)
            Host = Host.strip("[]")
            try:
                Port = int(PortS)
            except ValueError:
                continue
            if Host and 1 <= Port <= 65535:
                Out.append(VpnEndpoint(Host, Port, Scheme))
        return Out

    def Status(self) -> str:
        with self._Lock:
            Parts = [f"{P.Name}:{self._Count(P.Id)}/{len(P.Endpoints)}" for P in self._Providers]
        return ", ".join(Parts) if Parts else "(no providers)"

    def WarmAll(self) -> dict[str, int]:
        Result = {}
        for Prov in self._Providers:
            self._Refresh(Prov)
            Result[Prov.Name] = len(Prov.Endpoints)
        return Result


Pool = VpnPool()
