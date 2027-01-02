"""Interactive terminal interface for the full session tool."""

from __future__ import annotations

import getpass
import os
import shutil
import sys
import time
from pathlib import Path

from .device import DefaultDevice, DeviceRecord
from .paths import ArchLabel, EnsureDirs, PythonOk, WorkerBinary
from .bootstrap import EnsureReady
from .vpn_pool import Pool as VpnPool
from .store import AccountRecord, ProxyRecord, Store
from .worker import LaunchOptions, Search, SessionHub


class CliApp:
    def __init__(self) -> None:
        self.Store = Store()
        self.Hub = SessionHub(self.Store)
        self.Root = EnsureDirs()

    def Run(self) -> int:
        if not PythonOk():
            print("Python 3.10 or newer is required.")
            return 1
        try:
            print("  Preparing session worker (auto-install on first run)...")
            EnsureReady()
        except Exception as Error:
            print(f"  setup failed: {Error}")
            print("  You can retry later; some features need the worker binary.")
        self._Banner()
        while True:
            try:
                Choice = self._Menu(
                    [
                        ("1", "Profiles"),
                        ("2", "Launch / sessions"),
                        ("3", "Scripts"),
                        ("4", "Search"),
                        ("5", "Home place"),
                        ("6", "Settings / status"),
                        ("0", "Quit"),
                    ]
                )
            except (EOFError, KeyboardInterrupt):
                print()
                self.Hub.StopAll()
                return 0
            if Choice == "0":
                self.Hub.StopAll()
                return 0
            if Choice == "1":
                self._Profiles()
            elif Choice == "2":
                self._Sessions()
            elif Choice == "3":
                self._Scripts()
            elif Choice == "4":
                self._Search()
            elif Choice == "5":
                self._HomePlace()
            elif Choice == "6":
                self._Settings()

    def _Banner(self) -> None:
        Width = min(shutil.get_terminal_size((80, 20)).columns, 88)
        Line = "─" * Width
        print(Line)
        print("  AndRove CLI")
        print(f"  data: {self.Root}")
        print(f"  arch: {ArchLabel()}  worker: {WorkerBinary()}")
        print(Line)

    def _Menu(self, Items: list[tuple[str, str]]) -> str:
        print()
        for Key, Label in Items:
            print(f"  [{Key}] {Label}")
        return input("  > ").strip()

    def _Ask(self, Label: str, Default: str = "") -> str:
        Suffix = f" [{Default}]" if Default else ""
        Value = input(f"  {Label}{Suffix}: ").strip()
        return Value if Value else Default

    def _AskInt(self, Label: str, Default: int) -> int:
        Raw = self._Ask(Label, str(Default))
        try:
            return int(Raw)
        except ValueError:
            return Default

    def _AskBool(self, Label: str, Default: bool) -> bool:
        Raw = self._Ask(Label, "y" if Default else "n").lower()
        if Raw in ("y", "yes", "1", "true"):
            return True
        if Raw in ("n", "no", "0", "false"):
            return False
        return Default

    def _PickAccount(self) -> AccountRecord | None:
        Rows = self.Store.ListAccounts()
        if not Rows:
            print("  (no profiles)")
            return None
        for Index, Row in enumerate(Rows, 1):
            State = ""
            Live = self.Hub.Current(Row.Id)
            if Live:
                State = f"  · LIVE {Live.Summary}"
            Cookie = "cookie" if Row.HasCookie else "no cookie"
            print(f"  {Index}. {Row.Label}  ({Cookie}){State}")
        Raw = self._Ask("number", "")
        try:
            Index = int(Raw)
        except ValueError:
            return None
        if Index < 1 or Index > len(Rows):
            return None
        return Rows[Index - 1]

    def _Profiles(self) -> None:
        while True:
            Choice = self._Menu(
                [
                    ("1", "List"),
                    ("2", "Create"),
                    ("3", "Edit"),
                    ("4", "Delete"),
                    ("0", "Back"),
                ]
            )
            if Choice == "0":
                return
            if Choice == "1":
                Rows = self.Store.ListAccounts()
                if not Rows:
                    print("  (empty)")
                for Row in Rows:
                    Proxy = "direct" if Row.Proxy.IsEmpty() else f"{Row.Proxy.Scheme}://{Row.Proxy.Host}:{Row.Proxy.Port}"
                    print(f"  · {Row.Label}  id={Row.Id[:8]}…  {Proxy}  physics={Row.Physics}")
            elif Choice == "2":
                self._EditProfile(None)
            elif Choice == "3":
                Row = self._PickAccount()
                if Row:
                    self._EditProfile(Row)
            elif Choice == "4":
                Row = self._PickAccount()
                if Row and self._AskBool(f"delete {Row.Label}", False):
                    self.Store.DeleteAccount(Row.Id)
                    print("  deleted")

    def _EditProfile(self, Existing: AccountRecord | None) -> None:
        Label = self._Ask("label", Existing.Label if Existing else "profile")
        CookieIn = getpass.getpass("  credential (empty = keep): ")
        Cookie: str | None
        if CookieIn:
            Cookie = CookieIn.strip()
        else:
            Cookie = None if Existing else ""
        Mode = self._Ask("proxy mode (manual/dynamic/direct)", Existing.ProxyMode if Existing else "manual").lower()
        if Mode not in ("manual", "dynamic", "direct"):
            Mode = "manual"
        Proxy = ProxyRecord()
        if Mode == "manual":
            Host = self._Ask("proxy host (empty = none)", Existing.Proxy.Host if Existing else "")
            if Host:
                Proxy = ProxyRecord(
                    Scheme=self._Ask("proxy scheme", Existing.Proxy.Scheme if Existing else "socks5"),
                    Host=Host,
                    Port=self._AskInt("proxy port", Existing.Proxy.Port if Existing and Existing.Proxy.Port else 1080),
                    User=self._Ask("proxy user", Existing.Proxy.User if Existing else ""),
                    Password=getpass.getpass("  proxy password (empty = keep/none): ") or (Existing.Proxy.Password if Existing else ""),
                )
        Lua = self._AskInt("lua memory MiB", Existing.LuaMemoryMib if Existing else 64)
        Physics = self._AskBool("physics", Existing.Physics if Existing else True)
        Light = self._AskBool("lightweight", Existing.Lightweight if Existing else False)
        Device = Existing.Device if Existing else DefaultDevice()
        if self._AskBool("edit device fields", False):
            Device = DeviceRecord(
                Preset=self._Ask("preset (linux/windows/macos/phone/custom)", Device.Preset),
                UserAgent=self._Ask("user agent (optional)", Device.UserAgent),
                OsPlatform=self._Ask("os platform", Device.OsPlatform),
                OsName=self._Ask("os name", Device.OsName),
                Fingerprint=self._Ask("fingerprint (optional)", Device.Fingerprint),
            )
        Record = self.Store.SaveAccount(
            Existing.Id if Existing else None,
            Label,
            Cookie,
            Proxy,
            Lua,
            Physics,
            Light,
            Device,
            ProxyMode=Mode,
        )
        print(f"  saved {Record.Label} ({Record.Id})")

    def _HomePlace(self) -> None:
        Prefs = self.Store.Prefs()
        Place = self._AskInt("place id", int(Prefs.get("home_place_id") or 0))
        Job = self._Ask("job id", str(Prefs.get("home_job_id") or ""))
        Private = self._Ask("private link", str(Prefs.get("home_private") or ""))
        Seconds = self._AskInt("session seconds", int(Prefs.get("home_seconds") or 3600))
        self.Store.SetPrefs(home_place_id=Place, home_job_id=Job, home_private=Private, home_seconds=Seconds)
        print("  home launch saved")

    def _LaunchOptionsFor(self, Record: AccountRecord) -> LaunchOptions:
        Prefs = self.Store.Prefs()
        HomePlace = int(Prefs.get("home_place_id") or 0)
        HomeJob = str(Prefs.get("home_job_id") or "")
        HomePrivate = str(Prefs.get("home_private") or "")
        HomeSeconds = int(Prefs.get("home_seconds") or 3600)
        Place = HomePlace if HomePlace > 0 else Record.LastPlaceId
        Job = HomeJob if HomeJob else Record.LastJobId
        Private = HomePrivate if HomePrivate else Record.LastPrivate
        Seconds = HomeSeconds if (HomePlace > 0 or HomePrivate) else Record.LastSeconds
        Place = self._AskInt("place id", Place)
        Job = self._Ask("job id", Job)
        Private = self._Ask("private link", Private)
        Seconds = self._AskInt("seconds", Seconds)
        Sandbox = self._AskBool("sandbox/offline", False)
        JoinOnly = self._AskBool("join-only", False)
        Afk = self._AskBool("afk", False)
        AfkFps = None
        if Afk and self._AskBool("set afk fps", False):
            AfkFps = self._AskInt("afk fps 2..30", 8)
        return LaunchOptions(
            PlaceId=Place,
            JobId=Job,
            PrivateLink=Private,
            Sandbox=Sandbox,
            Seconds=Seconds,
            LuaMemoryMib=Record.LuaMemoryMib,
            Physics=Record.Physics,
            Lightweight=Record.Lightweight,
            Afk=Afk,
            AfkFps=AfkFps,
            JoinOnly=JoinOnly,
            AutoRejoin=Record.AutoRejoin,
        )

    def _Sessions(self) -> None:
        while True:
            Choice = self._Menu(
                [
                    ("1", "Start one"),
                    ("2", "Start all"),
                    ("3", "Stop one"),
                    ("4", "Stop all"),
                    ("5", "Status / logs"),
                    ("6", "Execute script text"),
                    ("7", "Chat"),
                    ("8", "Move / jump"),
                    ("9", "Proxy check"),
                    ("s", "Safe stop (staggered)"),
                    ("0", "Back"),
                ]
            )
            if Choice == "0":
                return
            if Choice == "1":
                Row = self._PickAccount()
                if not Row:
                    continue
                Secret = self.Store.LoadSecret(Row.Id)
                if Secret is None:
                    print("  missing profile")
                    continue
                Options = self._LaunchOptionsFor(Row)
                self.Store.RememberLaunch(Row.Id, Options.PlaceId, Options.JobId, Options.PrivateLink, Options.Seconds, Options.AutoRejoin)
                Prefs = self.Store.Prefs()
                MaxVpn = int(Prefs.get("max_profiles_per_vpn") or 3)
                Live = self.Hub.Open(Secret, Options, MaxPerVpn=MaxVpn)
                print(f"  started {Live.Secret.Record.Label}")
            elif Choice == "2":
                Prefs = self.Store.Prefs()
                Notes = []
                SkippedProxy = 0
                Started = 0
                for Row in self.Store.ListAccounts():
                    if self.Hub.Current(Row.Id):
                        Notes.append(f"{Row.Label}: already running")
                        continue
                    Secret = self.Store.LoadSecret(Row.Id)
                    if Secret is None or not Secret.Cookie:
                        Notes.append(f"{Row.Label}: no credential")
                        continue
                    HomePlace = int(Prefs.get("home_place_id") or 0)
                    HomePrivate = str(Prefs.get("home_private") or "")
                    Place = HomePlace if HomePlace > 0 else Row.LastPlaceId
                    Private = HomePrivate if HomePrivate else Row.LastPrivate
                    if Place <= 0 and not Private:
                        Notes.append(f"{Row.Label}: set home place")
                        continue
                    Options = LaunchOptions(
                        PlaceId=Place,
                        JobId=str(Prefs.get("home_job_id") or Row.LastJobId),
                        PrivateLink=Private,
                        Seconds=int(Prefs.get("home_seconds") or Row.LastSeconds),
                        LuaMemoryMib=Row.LuaMemoryMib,
                        Physics=Row.Physics,
                        Lightweight=Row.Lightweight,
                        AutoRejoin=Row.AutoRejoin,
                    )
                    MaxVpn = int(Prefs.get("max_profiles_per_vpn") or 3)
                    try:
                        self.Hub.Open(Secret, Options, MaxPerVpn=MaxVpn)
                        Notes.append(f"{Row.Label}: joining")
                        Started += 1
                    except Exception as Error:
                        Notes.append(f"{Row.Label}: {Error}")
                        if "proxy" in str(Error).lower() or "capacity" in str(Error).lower():
                            SkippedProxy += 1
            elif Choice == "3":
                Row = self._PickAccount()
                if Row:
                    self.Hub.Leave(Row.Id)
                    print("  stop requested")
            elif Choice == "4":
                self.Hub.StopAll()
                print("  all stopped")
            elif Choice == "5":
                for Live in self.Hub.Running():
                    print(f"  · {Live.Secret.Record.Label}: {Live.Summary} ready={Live.Ready}")
                    for Line in Live.Log[-12:]:
                        print(f"      {Line}")
                if not self.Hub.Running():
                    print("  (no live sessions)")
            elif Choice == "6":
                Source = self._ReadMultiline("script source")
                if not Source.strip():
                    continue
                Target = self._Ask("profile number or 'all'", "all")
                if Target.lower() == "all":
                    for Note in self.Hub.ExecuteAll(Source):
                        print(f"  {Note}")
                else:
                    Row = self._PickAccount()
                    if Row:
                        print("  " + self.Hub.Execute(Row.Id, Source))
            elif Choice == "7":
                Row = self._PickAccount()
                Text = self._Ask("message", "")
                if Row and Text:
                    print("  " + self.Hub.Execute(Row.Id, f'AndRove.Chat({Text!r})'))
            elif Choice == "8":
                Row = self._PickAccount()
                if not Row:
                    continue
                X = float(self._Ask("move X (-1..1)", "0") or 0)
                Z = float(self._Ask("move Z (-1..1)", "0") or 0)
                self.Hub.Execute(Row.Id, f"AndRove.Move({X}, {Z})")
                if self._AskBool("jump", False):
                    self.Hub.Execute(Row.Id, "AndRove.Jump()")
            elif Choice == "9":
                Row = self._PickAccount()
                if not Row:
                    continue
                Secret = self.Store.LoadSecret(Row.Id)
                if Secret is None:
                    continue
                Prefs = self.Store.Prefs()
                MaxVpn = int(Prefs.get("max_profiles_per_vpn") or 3)
                Options = LaunchOptions(ProxyCheckOnly=True, Seconds=60, LuaMemoryMib=Row.LuaMemoryMib, Physics=False)
                self.Hub.Open(Secret, Options, MaxPerVpn=MaxVpn)
                print("  proxy-check started; see status")
            elif Choice == "s":
                Prefs = self.Store.Prefs()
                Minutes = int(Prefs.get("safe_stop_minutes") or 30)
                Minutes = self._AskInt("safe-stop window minutes", Minutes)
                self.Store.SetPrefs(safe_stop_minutes=Minutes)
                self.Hub.SafeStopAll(Minutes * 60)
                print(f"  safe stop scheduled over {Minutes} minutes")

    def _ReadMultiline(self, Label: str) -> str:
        print(f"  {Label} (end with a single line: . )")
        Lines: list[str] = []
        while True:
            try:
                Line = input()
            except EOFError:
                break
            if Line.strip() == ".":
                break
            Lines.append(Line)
        return "\n".join(Lines)

    def _Scripts(self) -> None:
        while True:
            Choice = self._Menu(
                [
                    ("1", "List"),
                    ("2", "Create / edit"),
                    ("3", "Show"),
                    ("4", "Delete"),
                    ("5", "Run on profile"),
                    ("6", "Run on all running"),
                    ("7", "Toggle autoexec"),
                    ("0", "Back"),
                ]
            )
            if Choice == "0":
                return
            Rows = self.Store.ListScripts()
            if Choice == "1":
                if not Rows:
                    print("  (empty)")
                for Index, Row in enumerate(Rows, 1):
                    Flag = " autoexec" if Row.Autoexec else ""
                    print(f"  {Index}. {Row.Name}{Flag}")
            elif Choice == "2":
                Name = self._Ask("name", "script")
                Source = self._ReadMultiline("source")
                Auto = self._AskBool("autoexec", False)
                ExistingId = None
                if Rows:
                    Pick = self._Ask("replace existing number (empty = new)", "")
                    if Pick.isdigit() and 1 <= int(Pick) <= len(Rows):
                        ExistingId = Rows[int(Pick) - 1].Id
                Record = self.Store.SaveScript(ExistingId, Name, Source, Auto)
                print(f"  saved {Record.Name}")
            elif Choice == "3":
                Row = self._PickScript()
                if Row:
                    print(self.Store.ReadScript(Row.Id))
            elif Choice == "4":
                Row = self._PickScript()
                if Row and self._AskBool("delete", False):
                    self.Store.DeleteScript(Row.Id)
            elif Choice == "5":
                Script = self._PickScript()
                Acc = self._PickAccount()
                if Script and Acc:
                    print("  " + self.Hub.Execute(Acc.Id, self.Store.ReadScript(Script.Id)))
            elif Choice == "6":
                Script = self._PickScript()
                if Script:
                    for Note in self.Hub.ExecuteAll(self.Store.ReadScript(Script.Id)):
                        print(f"  {Note}")
            elif Choice == "7":
                Row = self._PickScript()
                if Row:
                    Source = self.Store.ReadScript(Row.Id)
                    self.Store.SaveScript(Row.Id, Row.Name, Source, not Row.Autoexec)
                    print(f"  autoexec={not Row.Autoexec}")

    def _PickScript(self):
        Rows = self.Store.ListScripts()
        if not Rows:
            print("  (no scripts)")
            return None
        for Index, Row in enumerate(Rows, 1):
            print(f"  {Index}. {Row.Name}")
        Raw = self._Ask("number", "")
        try:
            Index = int(Raw)
        except ValueError:
            return None
        if Index < 1 or Index > len(Rows):
            return None
        return Rows[Index - 1]

    def _Search(self) -> None:
        Query = self._Ask("query", "")
        if not Query:
            return
        Rows, Error = Search(Query)
        if Error:
            print(f"  {Error}")
            return
        if not Rows:
            print("  (no hits)")
            return
        for Place, Name, Playing, Creator in Rows[:40]:
            print(f"  {Place}\t{Name}\t{Playing}\t{Creator}")
        if self._AskBool("set first hit as home place", False) and Rows:
            Prefs = self.Store.Prefs()
            Prefs["home_place_id"] = Rows[0][0]
            self.Store.SetPrefs(**Prefs)
            print(f"  home place = {Rows[0][0]}")

    def _Settings(self) -> None:
        Binary = WorkerBinary()
        print(f"  home:     {self.Root}")
        print(f"  worker:   {Binary}  exists={Binary.is_file()}")
        print(f"  arch:     {ArchLabel()}")
        print(f"  sessions: {len(self.Hub.Running())}")
        Prefs = self.Store.Prefs()
        print(f"  place:    {Prefs.get('home_place_id')}  seconds={Prefs.get('home_seconds')}")
        print(f"  max/vpn:  {Prefs.get('max_profiles_per_vpn', 3)}")
        print(f"  safe-stop minutes: {Prefs.get('safe_stop_minutes', 30)}")
        print(f"  vpn load: {VpnPool.Status()}")
        Lang = self._Ask("language code (system/en/ru)", str(Prefs.get("language") or "system"))
        MaxVpn = self._AskInt("max profiles per VPN", int(Prefs.get("max_profiles_per_vpn") or 3))
        SafeMin = self._AskInt("safe-stop window minutes", int(Prefs.get("safe_stop_minutes") or 30))
        self.Store.SetPrefs(language=Lang, max_profiles_per_vpn=MaxVpn, safe_stop_minutes=SafeMin)
        if self._AskBool("rebuild worker now", False):
            try:
                from .bootstrap import EnsureWorker
                EnsureWorker(Force=True)
                print("  worker rebuilt")
            except Exception as Error:
                print(f"  {Error}")
        if self._AskBool("open log tail for a profile", False):
            Row = self._PickAccount()
            if Row:
                PathItem = self.Root / "logs" / f"{Row.Id}.log"
                if PathItem.is_file():
                    print(PathItem.read_text(encoding="utf-8")[-4000:])
                else:
                    print("  (no log)")


def Main(Argv: list[str] | None = None) -> int:
    Argv = list(sys.argv[1:] if Argv is None else Argv)
    App = CliApp()
    if Argv and Argv[0] in ("-h", "--help", "help"):
        print("Usage: androve | python -m androve_cli")
        print("Interactive terminal tool. Data under $ANDROVE_HOME or ~/.androve")
        print("Worker binary: $ANDROVE_WORKER or ~/.androve/bin/worker")
        return 0
    if Argv and Argv[0] == "status":
        print(f"home={EnsureDirs()}")
        print(f"worker={WorkerBinary()} exists={WorkerBinary().is_file()}")
        print(f"arch={ArchLabel()}")
        return 0
    return App.Run()
