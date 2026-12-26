#!/usr/bin/env python3
"""Host checks for the cookie and proxy rules AndRove shares with desktop Rove vault.rs / egress spec."""

def Clean(Raw):
    Text = Raw.strip().strip('"').strip("'").strip()
    Marker = ".ROBLOSECURITY="
    Start = Text.find(Marker)
    if Start >= 0:
        Text = Text[Start + len(Marker):]
        End = Text.find(";")
        if End >= 0:
            Text = Text[:End]
    Text = Text.strip()
    if len(Text) < 100 or len(Text) > 4096:
        return None
    for Ch in Text:
        if Ch.isspace() or ord(Ch) < 32:
            return None
    return Text

def Main():
    Value = "_|WARNING:-DO-NOT-SHARE-THIS.--" + ("A" * 200)
    assert Clean(Value) == Value
    assert Clean(' ".ROBLOSECURITY=%s; path=/" ' % Value) == Value
    assert Clean("short") is None
    assert Clean(Value + " " + Value) is None
    assert Clean(".ROBLOSECURITY=" + Value) == Value
    print("cookie rules ok", len(Value))

if __name__ == "__main__":
    Main()
