"""Dynamic VPN/proxy pool: spread profiles across free sources from the catalog."""

from __future__ import annotations

import json
import random
import threading
import time
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path

from .paths import EnsureDirs
from .store import ProxyRecord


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


class VpnPool:
    def __init__(self) -> None:
        self._Lock = threading.Lock()
        self._Providers: list[VpnProvider] = []
        self._Assign: dict[str, str] = {}  # profile id -> provider id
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

    def _Count(self, ProviderId: str) -> int:
        return sum(1 for V in self._Assign.values() if V == ProviderId)

    def Release(self, ProfileId: str) -> None:
        with self._Lock:
            self._Assign.pop(ProfileId, None)

    def Assign(self, ProfileId: str, MaxPerVpn: int = 3) -> ProxyRecord | None:
        """Prefer spreading: fill empty providers first, never exceed MaxPerVpn."""
        MaxPerVpn = max(1, min(50, MaxPerVpn))
        with self._Lock:
            if ProfileId in self._Assign:
                Pid = self._Assign[ProfileId]
                Prov = next((P for P in self._Providers if P.Id == Pid), None)
                if Prov:
                    Ep = self._PickEndpoint(Prov)
                    if Ep:
                        return self._ToProxy(Ep)
            # Sort providers by current load ascending (spread)
            Ranked = sorted(self._Providers, key=lambda P: (self._Count(P.Id), random.random()))
            for Prov in Ranked:
                if self._Count(Prov.Id) >= MaxPerVpn:
                    continue
                Ep = self._PickEndpoint(Prov)
                if not Ep:
                    continue
                self._Assign[ProfileId] = Prov.Id
                return self._ToProxy(Ep)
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
        for Source in Prov.Sources:
            try:
                Found.extend(self._Fetch(Source, Prov.Scheme))
            except Exception:
                continue
        # de-dupe
        Seen = set()
        Clean: list[VpnEndpoint] = []
        for Ep in Found:
            Key = (Ep.Host, Ep.Port, Ep.Scheme)
            if Key in Seen:
                continue
            Seen.add(Key)
            Clean.append(Ep)
        Prov.Endpoints = Clean[:80]
        Prov.LoadedAt = time.time()

    def _Fetch(self, Source: dict, DefaultScheme: str) -> list[VpnEndpoint]:
        Url = str(Source.get("url") or "")
        Kind = str(Source.get("type") or "text_lines")
        Req = urllib.request.Request(Url, headers={"User-Agent": "AndRoveCli/1.0"})
        with urllib.request.urlopen(Req, timeout=20) as Resp:
            Body = Resp.read().decode("utf-8", "ignore")
        Out: list[VpnEndpoint] = []
        if Kind == "json_list":
            Data = json.loads(Body)
            if isinstance(Data, dict):
                Data = Data.get("proxies") or Data.get("data") or Data.get("list") or []
            HostKey = str(Source.get("host_key") or "server")
            PortKey = str(Source.get("port_key") or "port")
            for Item in Data if isinstance(Data, list) else []:
                if not isinstance(Item, dict):
                    continue
                if Item.get("active") is False:
                    continue
                Host = str(Item.get(HostKey) or Item.get("host") or Item.get("ip") or "")
                Port = int(Item.get(PortKey) or Item.get("port") or 0)
                if Host and Port > 0:
                    Out.append(VpnEndpoint(Host=Host, Port=Port, Scheme=DefaultScheme))
        else:
            for Line in Body.splitlines():
                Line = Line.strip()
                if not Line or Line.startswith("#"):
                    continue
                # host:port or scheme://host:port
                Line = Line.split()[0]
                Scheme = DefaultScheme
                if "://" in Line:
                    Scheme, Rest = Line.split("://", 1)
                    Line = Rest.split("@")[-1]
                if ":" not in Line:
                    continue
                Host, PortS = Line.rsplit(":", 1)
                Host = Host.strip("[]")
                try:
                    Port = int(PortS)
                except ValueError:
                    continue
                if Host and 1 <= Port <= 65535:
                    Out.append(VpnEndpoint(Host=Host, Port=Port, Scheme=Scheme.replace("socks5h", "socks5")))
        return Out

    def Status(self) -> str:
        with self._Lock:
            Parts = [f"{P.Name}:{self._Count(P.Id)}" for P in self._Providers]
        return ", ".join(Parts) if Parts else "(no providers)"


Pool = VpnPool()
