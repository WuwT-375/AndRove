//! TextService:GetTextSize against a real client, per Enum.Font (read on a
//! real 0.751 client, 23 Dec 2026: macOS on an Apple M4 in Work at a Pizza
//! Place, an executor at identity 8). The fixture holds what the real client
//! printed for the probe below; Rove runs the same probe and every value must
//! match, except the few listed in `ALLOWED`, which are within 1 px (3 px for
//! the Gotham faces, whose files are not in the client's content).
use super::world::{World, WorldRef};
use mlua::Lua;
use serde_json::json;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

const FIXTURE: &str = include_str!("../../../tests/fixtures/real-client/text-metrics-0751.txt");

/// The real probe (ts3-real.luau and the TextService lines of the mv/mv2
/// probes), printing the same records.
const PROBE: &str = r#"
local TS = game:GetService("TextService")
local out = {}
local fonts = {"Legacy","Arial","ArialBold","SourceSans","SourceSansBold","SourceSansLight","SourceSansItalic","Bodoni","Garamond","Cartoon","Code","Highway","SciFi","Arcade","Fantasy","Antique","SourceSansSemibold","Gotham","GothamMedium","GothamBold","GothamBlack","AmaticSC","Bangers","Creepster","DenkOne","Fondamento","FredokaOne","GrenzeGotisch","IndieFlower","JosefinSans","Jura","Kalam","LuckiestGuy","Merriweather","Michroma","Nunito","Oswald","PatrickHand","PermanentMarker","Roboto","RobotoCondensed","RobotoMono","Sarpanch","SpecialElite","TitilliumWeb","Ubuntu","BuilderSans","BuilderSansMedium","BuilderSansBold","BuilderSansExtraBold","Arimo","ArimoBold"}
local big = Vector2.new(100000, 100000)
for _, f in fonts do
  local fe = Enum.Font[f]
  local w = {}
  for c = 32, 126 do w[#w + 1] = TS:GetTextSize(string.char(c), 100, fe, big).X end
  out[#out + 1] = "C|" .. f .. "|" .. table.concat(w, ",")
  local h = {}
  for _, s in {"AV","To","Wa","LT","Ty","Yo","AT","VA","P.","r.","ff","fi","AVAVAVAVAV","Hello World 123","The quick brown fox jumps over the lazy dog"} do h[#h + 1] = s .. "=" .. TS:GetTextSize(s, 100, fe, big).X end
  out[#out + 1] = "P|" .. f .. "|" .. table.concat(h, ";")
  local z = {}
  for _, sz in {1, 6, 8, 10, 13, 14, 17, 20, 25, 33, 50} do local v = TS:GetTextSize("Hello World 123", sz, fe, big) z[#z + 1] = sz .. "=" .. v.X .. "x" .. v.Y end
  out[#out + 1] = "S|" .. f .. "|" .. table.concat(z, ";")
  local y = {}
  for _, s in {"a\nb", "a\n\nb", "x", "\n"} do local v = TS:GetTextSize(s, 20, fe, big) y[#y + 1] = string.format("%q", s) .. "=" .. v.X .. "x" .. v.Y end
  out[#out + 1] = "L|" .. f .. "|" .. table.concat(y, ";")
end
local wr = {}
for _, wd in {20, 50, 77, 100, 150, 200, 333} do local v = TS:GetTextSize("The quick brown fox jumps over the lazy dog", 18, Enum.Font.Arial, Vector2.new(wd, 10000)) wr[#wr + 1] = wd .. "=" .. v.X .. "x" .. v.Y end
out[#out + 1] = "W|Arial18|" .. table.concat(wr, ";")
wr = {}
for _, wd in {20, 50, 77, 100, 150, 200, 333} do local v = TS:GetTextSize("Supercalifragilistic expialidocious word", 20, Enum.Font.SourceSans, Vector2.new(wd, 10000)) wr[#wr + 1] = wd .. "=" .. v.X .. "x" .. v.Y end
out[#out + 1] = "W|SourceSans20|" .. table.concat(wr, ";")
wr = {}
for _, hh in {5, 15, 25, 45} do local v = TS:GetTextSize("a b c d e f g h", 20, Enum.Font.SourceSans, Vector2.new(30, hh)) wr[#wr + 1] = hh .. "=" .. v.X .. "x" .. v.Y end
out[#out + 1] = "H|SourceSans20|" .. table.concat(wr, ";")
local function e(k, f) local ok, v = pcall(f); out[#out + 1] = "M|" .. k .. "=" .. (ok and ("OK:" .. tostring(v)) or ("E:" .. tostring(v))) end
e("ts.size14", function() return TS:GetTextSize("Hello World", 14, Enum.Font.SourceSans, Vector2.new(1000, 1000)) end)
e("ts.size24g", function() return TS:GetTextSize("The quick brown fox jumps", 24, Enum.Font.Gotham, Vector2.new(1000, 1000)) end)
e("ts.sizewrap", function() return TS:GetTextSize("The quick brown fox jumps over the lazy dog", 18, Enum.Font.Arial, Vector2.new(100, 1000)) end)
e("ts.sizeempty", function() return TS:GetTextSize("", 14, Enum.Font.SourceSans, Vector2.new(1000, 1000)) end)
e("ts.sizebold", function() return TS:GetTextSize("ABCDEFG 123", 20, Enum.Font.SourceSansBold, Vector2.new(1000, 1000)) end)
e("ts.sizecode", function() return TS:GetTextSize("print(1)", 16, Enum.Font.Code, Vector2.new(1000, 1000)) end)
e("ts_fonts", function() local t = {} for _, f in fonts do local ok, v = pcall(function() return TS:GetTextSize("Hello World 123", 20, Enum.Font[f], Vector2.new(10000, 10000)) end) table.insert(t, f .. "=" .. (ok and tostring(v) or "ERR")) end return table.concat(t, ";") end)
e("ts_sizes", function() local t = {} for _, s in {8, 9, 10, 11, 12, 14, 18, 24, 28, 32, 36, 42, 48, 60, 96, 100} do table.insert(t, s .. "=" .. tostring(TS:GetTextSize("Hello World 123", s, Enum.Font.SourceSans, Vector2.new(10000, 10000)))) end return table.concat(t, ";") end)
e("ts_chars", function() local t = {} for _, c in {"a","i","W","m"," ","1","!","Ab","AV","Wa","\t","é","日本","👍"} do table.insert(t, string.format("%q", c) .. "=" .. tostring(TS:GetTextSize(c, 20, Enum.Font.SourceSans, Vector2.new(10000, 10000)))) end return table.concat(t, ";") end)
REPORT = table.concat(out, "\n")
"#;

/// Real-client values Rove misses, as (record, item, real, Rove). Each is the
/// width within 1 px of a .5 boundary in Rove's model, except Gotham (see
/// tools/font_metrics/gen.py: its advances come from the real client's own
/// whole-pixel widths at TextSize 100, so other sizes carry up to half a pixel
/// per glyph, and its kerning beyond the measured pairs is a mean).
const ALLOWED: &[(&str, &str, &str, &str)] = &[
    // Arimo: Rove is 0.06 px over the .5 boundary at these sizes.
    ("S|Legacy", "33", "308x49", "309x49"),
    ("S|Arial", "8", "55x8", "56x8"),
    ("S|Arial", "14", "92x14", "93x14"),
    ("S|ArialBold", "8", "58x8", "59x8"),
    ("S|ArialBold", "10", "71x10", "72x10"),
    ("S|Arimo", "8", "55x8", "56x8"),
    ("S|Arimo", "14", "92x14", "93x14"),
    ("S|ArimoBold", "8", "58x8", "59x8"),
    ("S|ArimoBold", "10", "71x10", "72x10"),
    ("P|DenkOne", "The quick brown fox jumps over the lazy dog", "1549", "1550"),
    ("S|PermanentMarker", "1", "11x1", "12x1"),
    ("P|Gotham", "AVAVAVAVAV", "559", "558"),
    ("P|Gotham", "Hello World 123", "631", "632"),
    ("P|Gotham", "The quick brown fox jumps over the lazy dog", "1850", "1849"),
    ("S|Gotham", "1", "13x1", "12x1"),
    ("S|Gotham", "13", "88x13", "87x13"),
    ("S|Gotham", "17", "113x17", "112x17"),
    ("P|GothamMedium", "AVAVAVAVAV", "571", "573"),
    ("P|GothamMedium", "Hello World 123", "641", "643"),
    ("P|GothamMedium", "The quick brown fox jumps over the lazy dog", "1880", "1877"),
    ("S|GothamMedium", "20", "133x20", "134x20"),
    ("S|GothamMedium", "33", "216x33", "217x33"),
    ("S|GothamMedium", "50", "324x50", "325x50"),
    ("P|GothamBold", "Hello World 123", "664", "666"),
    ("P|GothamBold", "The quick brown fox jumps over the lazy dog", "1950", "1948"),
    ("S|GothamBold", "17", "118x17", "119x17"),
    ("L|GothamBold", "\"a\\\nb\"", "12x40", "11x40"),
    ("L|GothamBold", "\"a\\\n\\\nb\"", "12x60", "11x60"),
    ("P|GothamBlack", "AVAVAVAVAV", "630", "633"),
    ("P|GothamBlack", "Hello World 123", "691", "694"),
    ("P|GothamBlack", "The quick brown fox jumps over the lazy dog", "2031", "2028"),
    ("S|GothamBlack", "17", "123x17", "124x17"),
    ("S|GothamBlack", "25", "178x25", "179x25"),
    ("S|GothamBlack", "50", "349x50", "350x50"),
    ("M|ts_fonts", "GothamMedium", "133, 20", "134, 20"),
];

/// Records ("C|Font", items) from a report: records start with a tag; a line
/// without one continues the previous record (%q prints "\" + newline).
fn records(report: &str) -> BTreeMap<String, Vec<(String, String)>> {
    let mut raw: Vec<String> = Vec::new();
    for line in report.strip_suffix('\n').unwrap_or(report).split('\n') {
        let tagged = line.len() > 2 && line.as_bytes()[1] == b'|' && "CPSLWHM".contains(&line[..1]);
        match raw.last_mut() {
            Some(last) if !tagged => {
                last.push('\n');
                last.push_str(line);
            }
            _ => raw.push(line.to_owned()),
        }
    }
    let split = |body: &str| -> Vec<(String, String)> {
        body.split(';')
            .map(|item| {
                let (k, v) = item.rsplit_once('=').expect("item=value");
                (k.to_owned(), v.to_owned())
            })
            .collect()
    };
    let mut out = BTreeMap::new();
    for record in raw.iter().filter(|r| !r.is_empty()) {
        let (tag, rest) = record.split_at(2);
        let (name, items) = if tag == "M|" {
            let (key, value) = rest.split_once('=').expect("M|key=value");
            let items = match value.strip_prefix("OK:") {
                Some(body) if key.starts_with("ts_") => split(body),
                _ => vec![(String::new(), value.to_owned())],
            };
            (key, items)
        } else {
            let (name, body) = rest.split_once('|').expect("tag|name|body");
            let items = if tag == "C|" {
                let chars = (32u8..).map(|c| char::from(c).to_string());
                chars.zip(body.split(',').map(str::to_owned)).collect()
            } else {
                split(body)
            };
            (name, items)
        };
        out.insert(format!("{tag}{name}"), items);
    }
    out
}

fn rove_report() -> String {
    let snapshot = json!({"version":1,"sequence":3,"local_player":"lp",
        "services":{"Workspace":"ws","Players":"players"},
        "nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game","properties":{},"server_owned":true},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true},
        {"id":"lp","class_name":"Player","name":"Tester","parent":"players","properties":{"UserId":1},"server_owned":true}
    ]});
    let world: WorldRef = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    super::install_bindings(&lua, &world).unwrap();
    lua.load(PROBE).exec().unwrap();
    lua.globals().get("REPORT").unwrap()
}

#[test]
fn get_text_size_matches_a_real_client_for_every_enum_font() {
    let real = records(FIXTURE);
    let rove = records(&rove_report());
    let mut matched = 0usize;
    let mut misses = Vec::new();
    for (record, items) in &real {
        let ours = rove.get(record).unwrap_or_else(|| panic!("Rove printed no {record}"));
        assert_eq!(items.len(), ours.len(), "{record}");
        for ((key, want), (our_key, got)) in items.iter().zip(ours) {
            assert_eq!(key, our_key, "{record}");
            if want == got {
                matched += 1;
            } else {
                misses.push((record.as_str(), key.as_str(), want.as_str(), got.as_str()));
            }
        }
    }
    let unexpected: Vec<_> = misses.iter().filter(|m| !ALLOWED.contains(m)).collect();
    let fixed: Vec<_> = ALLOWED.iter().filter(|a| !misses.contains(a)).collect();
    assert!(unexpected.is_empty() && fixed.is_empty(), "unexpected: {unexpected:#?}\nno longer missed: {fixed:#?}");
    assert!(matched > 6500, "{matched}");
}

/// Labels lay their text out with the same metrics: TextBounds, TextFits,
/// AutomaticSize and wrapping read what GetTextSize reads for that text.
#[test]
fn labels_measure_their_text_like_get_text_size() {
    let snapshot = json!({"version":1,"sequence":1,"local_player":"lp",
        "display":{"size":[800,600],"device_insets":[0,0,0,0],"core_insets":[0,0,0,0]},
        "services":{"Players":"players"},
        "nodes":[
        {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{},"server_owned":true},
        {"id":"players","class_name":"Players","name":"Players","parent":"game","properties":{},"server_owned":true},
        {"id":"lp","class_name":"Player","name":"Tester","parent":"players","properties":{"UserId":1},"server_owned":true},
        {"id":"pg","class_name":"PlayerGui","name":"PlayerGui","parent":"lp","properties":{}}
    ]});
    let world: WorldRef = Rc::new(RefCell::new(World::from_snapshot(&snapshot, None).unwrap()));
    let lua = Lua::new();
    super::install_bindings(&lua, &world).unwrap();
    lua.load(
        r#"
        local TS = game:GetService("TextService")
        local sg = Instance.new("ScreenGui", game:GetService("Players").LocalPlayer.PlayerGui)
        local label = Instance.new("TextLabel", sg)
        label.Size = UDim2.fromOffset(200, 50)
        label.Font = Enum.Font.SourceSans
        label.TextSize = 20
        label.Text = "Hello World 123"
        assert(label.TextBounds == Vector2.new(110, 20), tostring(label.TextBounds))
        assert(label.TextFits)
        label.Font = Enum.Font.Legacy
        assert(label.TextBounds == Vector2.new(191, 30), tostring(label.TextBounds))
        -- FontFace is what is measured: Gotham Medium through Font.new.
        label.FontFace = Font.new("rbxasset://fonts/families/GothamSSm.json", Enum.FontWeight.Medium)
        assert(label.TextBounds == TS:GetTextSize(label.Text, 20, Enum.Font.GothamMedium, Vector2.new(1e4, 1e4)))
        -- Wrapping breaks at spaces like GetTextSize (72x90 on a real client).
        label.Font = Enum.Font.Arial
        label.TextSize = 18
        label.Text = "The quick brown fox jumps over the lazy dog"
        label.TextWrapped = true
        label.Size = UDim2.fromOffset(77, 200)
        assert(label.TextBounds == Vector2.new(72, 90), tostring(label.TextBounds))
        label.Size = UDim2.fromOffset(77, 50)
        assert(not label.TextFits)
        -- AutomaticSize grows the label to its text.
        label.TextWrapped = false
        label.Font = Enum.Font.SourceSans
        label.TextSize = 20
        label.Text = "Hello World 123"
        label.Size = UDim2.fromOffset(0, 0)
        label.AutomaticSize = Enum.AutomaticSize.XY
        assert(label.AbsoluteSize == Vector2.new(110, 20), tostring(label.AbsoluteSize))
        -- An empty label is one line tall.
        label.Text = ""
        assert(label.TextBounds == Vector2.new(0, 20), tostring(label.TextBounds))
        -- Rich text: a line is as tall as its largest run.
        label.RichText = true
        label.Text = 'A<font size="40">B</font>'
        assert(label.TextBounds.Y == 40, tostring(label.TextBounds))
        -- LineHeight spaces lines apart, not after the last one.
        label.RichText = false
        label.Text = "A\nB"
        label.LineHeight = 1.5
        assert(label.TextBounds.Y == 50, tostring(label.TextBounds))
        "#,
    )
    .exec()
    .unwrap();
}
