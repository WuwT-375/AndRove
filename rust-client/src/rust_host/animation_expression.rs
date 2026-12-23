//! Graph expressions driving numeric inputs. Never run asset text as Luau.
use super::*;
use crate::rust_host::cframe::{self, CFrameValue};
use crate::rust_host::enums;

#[test]
fn graph_enum_parameters_keep_their_type() {
    let lua = Lua::new();
    crate::rust_host::enums::install(&lua).unwrap();
    cframe::install(&lua).unwrap();
    crate::rust_host::numeric::install(&lua).unwrap();
    let defaults = serde_json::Map::from_iter([("Order".into(),json!({"$enum":{"type":"RotationOrder","value":0}}))]);
    let params = lua.create_table().unwrap();
    for text in [
        "return if Order==Enum.Axis.X then 99 else Order.Value",
        "return if Order.Name=='XYZ' then 2 else 1",
        "return if Order.EnumType==Enum.RotationOrder then 1 else 0",
        "return CFrame.fromEulerAngles(.3,.4,.5,Order).LookVector.X",
    ] {
        let formula = Formula::parse(text, &defaults).unwrap_or_else(|| panic!("{text}"));
        for order in ["XYZ","ZXY","YXZ"] {
            let item = crate::rust_host::enums::enum_item(&lua,"RotationOrder",order).unwrap();
            lua.globals().set("Order",item.clone()).unwrap();
            params.set("Order",if order=="XYZ" { None } else { Some(item) }).unwrap();
            assert_eq!(formula.evaluate(Some(&params)), Some(lua.load(text).eval::<f64>().unwrap()), "{text}");
        }
    }
}

#[test]
fn graph_rotation_orders_match_luau() {
    let lua = Lua::new();
    crate::rust_host::enums::install(&lua).unwrap();
    cframe::install(&lua).unwrap();
    crate::rust_host::numeric::install(&lua).unwrap();
    let defaults = serde_json::Map::new();
    for name in ["XYZ", "XZY", "YZX", "YXZ", "ZXY", "ZYX"] {
        for body in [
            "return CFrame.fromEulerAngles(.2,.7,-.4,o).RightVector.Y",
            "local x,y,z=CFrame.Angles(.2,.7,-.4):ToEulerAngles(o) return x+2*y+3*z",
            "local f=CFrame.fromEulerAngles(math.pi/2,math.pi/2,.3,o) local x,y,z=f:toEulerAngles(o) return x+y+z",
            "return CFrame.fromEulerAngles(CFrame.Angles(.2,.7,.4):ToEulerAngles(o)).LookVector.X",
            "return if o.Name=='XYZ' then 9 else o.Value",
        ] {
            let text = format!("local o=Enum.RotationOrder.{name} {body}");
            let expected = lua.load(&text).eval::<f64>().unwrap();
            let actual = Formula::parse(&text, &defaults).and_then(|f| f.evaluate(None));
            assert_eq!(actual, Some(expected), "{text}");
        }
    }
    for bad in [
        "CFrame.fromEulerAngles(1,2,3,0).X",
        "CFrame.fromEulerAngles(1,2,3,Enum.RotationOrder.BAD).X",
        "CFrame.identity:ToEulerAngles(nil)",
        "CFrame.identity:ToEulerAngles('XYZ')",
        "CFrame.identity:ToEulerAngles(Enum.Axis.X)",
    ] {
        assert!(Formula::parse(bad, &defaults).and_then(|f| f.evaluate(None)).is_none(), "{bad}");
    }
}

#[test]
fn graph_cframe_math_matches_luau() {
    let lua = Lua::new();
    enums::install(&lua).unwrap();
    crate::rust_host::cframe::install(&lua).unwrap();
    crate::rust_host::numeric::install(&lua).unwrap();
    let defaults = serde_json::Map::new();
    for expression in [
        "CFrame.identity.LookVector.Z",
        "Vector3.FromAxis(Enum.Axis.X).X",
        "Vector3.fromAxis('Top').Y",
        "Vector3.FromAxis(2.9).Z",
        "Vector3.FromNormalId(Enum.NormalId.Front).Z",
        "Vector3.fromNormalId('le'..'ft').X",
        "Vector3.FromNormalId(4).Y",
        "Vector3.max(Vector3.zero,Vector3.new(-1,2),Vector3.new(4)).Magnitude",
        "Vector3.min(CFrame.identity:PointToWorldSpace(Vector3.one,-Vector3.xAxis)).X",
        "Vector3.max(Vector3.new(1,2,3)).Z",
        "if CFrame.identity:FuzzyEq(CFrame.new(.000009,0,0)) then 1 else 0",
        "if CFrame.new(1000,0,0):FuzzyEq(CFrame.new(1001,0,0),-.001) then 1 else 0",
        "if CFrame.identity:FuzzyEq(CFrame.Angles(0,.0101,0),.01) then 1 else 0",
        "if CFrame.identity:FuzzyEq(CFrame.Angles(.01,0,0),.01) then 1 else 0",
        "if CFrame.identity:FuzzyEq(CFrame.identity,.1) then 1 else 0",
        "CFrame.Angles(.4,.5,.6):ToOrientation()",
        "CFrame.Angles(.4,.5,.6):toEulerAnglesXYZ()",
        "CFrame.Angles(.4,.5,.6):ToAxisAngle().Z",
        "CFrame.new(1,2,3):components()",
        "CFrame.Angles(.4,.5,.6):AngleBetween(CFrame.identity)",
        "CFrame.fromMatrix(Vector3.zero,Vector3.xAxis*2,Vector3.yAxis):Orthonormalize().RightVector.X",
        "CFrame.lookAt(Vector3.one,Vector3.new(4,6,8)).LookVector.X",
        "CFrame.lookAt(Vector3.zero,Vector3.yAxis,Vector3.yAxis).RightVector.Z",
        "CFrame.lookAlong(Vector3.one,Vector3.new(4,6,8),Vector3.zAxis).UpVector.Y",
        "CFrame.lookAlong(Vector3.one,Vector3.xAxis).LookVector.X",
        "CFrame.fromMatrix(Vector3.one,Vector3.xAxis*2,Vector3.yAxis*3).ZVector.Z",
        "CFrame.fromMatrix(Vector3.one,Vector3.xAxis,Vector3.yAxis,-Vector3.zAxis).LookVector.Z",
        "CFrame.fromAxisAngle(Vector3.new(1,2,3),.8).RightVector.Y",
        "CFrame.fromRotationBetweenVectors(Vector3.xAxis,-Vector3.xAxis).RightVector.X",
        "CFrame.fromRotationBetweenVectors(Vector3.zAxis,Vector3.one).LookVector.Y",
        "CFrame.new(Vector3.new(1,2,3)).Position.Magnitude",
        "CFrame.new(Vector3.zero,Vector3.xAxis).LookVector.X",
        "(CFrame.Angles(0,math.pi/2,0)*Vector3.xAxis).Z",
        "(CFrame.new(1,2,3)*CFrame.Angles(.5,.1,.2)).UpVector.Y",
        "(CFrame.Angles(.2,.4,.6)*CFrame.new(1,2,3)).X",
        "(CFrame.new(2,3,4)-Vector3.one).Y",
        "(CFrame.new()+Vector3.one).Rotation.RightVector.X",
        "Vector3.new(1,2,3):Dot(Vector3.new(4,-1,2))",
        "Vector3.xAxis:Cross(Vector3.yAxis):Dot(Vector3.zAxis)",
        "Vector2.new(-2,3):Cross(Vector2.new(1,5))",
        "Vector2.new(1,2):lerp(Vector2.new(3,7),.25):Dot(Vector2.yAxis)",
        "Color3.fromRGB(15,200,30):Lerp(Color3.new(1,0,0),.3).G",
        "CFrame.Angles(0,.5,0):Lerp(CFrame.new(1,2,3),.5).LookVector.X",
        "CFrame.new(3,4,5):Inverse().Y",
        "Vector2.xAxis:Angle(-Vector2.yAxis,true)",
        "Vector2.xAxis:Angle(-Vector2.yAxis)",
        "Vector3.xAxis:Angle(Vector3.yAxis,-Vector3.zAxis)",
        "Vector3.new(1,2,3):Angle(Vector3.new(-1,5,2))",
        "Vector3.zero:Angle(Vector3.one)",
        "Vector3.new(-2.7,1.3,0):Floor():Abs():Sign().Magnitude",
        "Vector2.new(-1.2,3.9):Ceil():Max(Vector2.zero).Y",
        "Vector3.new(2,3,4):Min(Vector3.one,Vector3.xAxis):Max().Magnitude",
        "if Vector2.one:FuzzyEq(Vector2.new(1.01,1),.01) then 1 else 0",
        "if Vector3.one:isClose(Vector3.new(1,1,1.01)) then 1 else 0",
        "if Vector3.one:FuzzyEq(Vector3.new(1,1,1.01),-.01) then 1 else 0",
        "CFrame.Angles(.4,.7,.8):ToObjectSpace(CFrame.new(3,4,5)).X",
        "CFrame.Angles(.4,.7,.8):ToWorldSpace(CFrame.new(3,4,5)).Z",
        "CFrame.new(1,2,3):toObjectSpace():inverse().Y",
        "CFrame.new(3,4,5):PointToWorldSpace().Y",
        "CFrame.new(3,4,5):VectorToWorldSpace(Vector3.one).X",
        "CFrame.Angles(.2,.7,.1):VectorToObjectSpace(Vector3.yAxis):Dot(Vector3.zAxis)",
        "(CFrame.new(90000,50000,-40000)*CFrame.Angles(.4,.3,.2)):PointToObjectSpace(Vector3.new(90001,50003,-40002)).Y",
        "CFrame.new(2,3,4):pointToWorldSpace(Vector3.one,Vector3.zero).Z",
    ] {
        let expected = lua
            .load(format!("return {expression}"))
            .eval::<f64>()
            .unwrap();
        let actual = Formula::parse(expression, &defaults).and_then(|f| f.evaluate(None));
        assert!(
            actual.is_some_and(|x| (x - expected).abs() < 1e-6),
            "{expression}: {actual:?} vs {expected}"
        );
    }
}

#[test]
fn vector_graph_inputs_support_components_and_arithmetic() {
    let defaults = serde_json::Map::from_iter([
        ("Move".into(), json!({"$vector3":[3,0,4]})),
        ("Stick".into(), json!({"$vector2":[0.25,0.5]})),
        ("Tint".into(), json!({"$color3":[0.25,0.5,1]})),
    ]);
    for (text, want) in [
        ("Move.Magnitude", 5.),
        ("Move.Unit.Z", 0.8),
        ("(Move - Vector3.new(3,0,0)).Magnitude", 4.),
        ("(2 * Stick + Vector2.xAxis).X", 1.5),
        ("(-Stick / 2).Y", -0.25),
        ("(Vector3.one * Move).Z", 4.),
        ("(Vector2.new(3,4) + Vector2.zero).Unit.X", 0.6),
        ("Color3.fromRGB(255,128,0).G", 128. / 255.),
        ("Tint.R + Color3.new(1,0.5,0).G", 0.75),
        (
            "local v=Move*2\nreturn if v.Magnitude>1 then v.Unit.X else 0",
            0.6,
        ),
    ] {
        let actual = Formula::parse(text, &defaults).and_then(|f| f.evaluate(None));
        assert!(
            actual.is_some_and(|n| (n - want).abs() < 1e-6),
            "{text}: {actual:?}"
        );
    }
    for bad in [
        "Move.R",
        "Vector3.FromAxis(Enum.NormalId.Right).X",
        "Vector3.FromNormalId(Enum.Axis.X).X",
        "Vector3.FromAxis(3).X",
        "Vector3.FromNormalId('Bad').X",
        "Vector3.min(Stick).X",
        "Vector3.max(Move,Stick).X",
        "Vector3.min().X",
        "Stick.Z",
        "(Move + Stick).X",
        "Vector3.zero.Unit.X",
        "Tint.X",
        "Tint:Dot(Tint)",
        "Move:Cross(Stick).X",
        "Move:Lerp(Stick,.25).Y",
        "Stick:Dot()",
        "Move:Dot(Move,1)",
        "Move:Destroy()",
        "CFrame.lookAt(Move,Stick).X",
        "CFrame.lookAlong(Move,Move,Tint).Y",
        "CFrame.fromMatrix(Move,Move).X",
        "CFrame.fromMatrix(Move,Move,Move,Stick).X",
        "CFrame.fromAxisAngle(Move,Move).X",
        "CFrame.fromAxisAngle(Vector3.zero,1).Y",
        "CFrame.fromRotationBetweenVectors(Stick,Move).Z",
        "Move:Angle(Move,true)",
        "Move:Angle(Move,nil)",
        "Stick:Angle(Move)",
        "Move:Min(Move,Stick).X",
        "Tint:Abs().R",
        "if Stick:FuzzyEq(Stick,1) then 1 else 0",
        "if CFrame.identity:FuzzyEq(CFrame.identity,.101) then 1 else 0",
        "if CFrame.identity:FuzzyEq(Move) then 1 else 0",
        "if CFrame.identity:FuzzyEq(CFrame.identity,nil) then 1 else 0",
        "if CFrame.identity:isClose(CFrame.identity) then 1 else 0",
        "if Stick:isClose(Stick) then 1 else 0",
        "Move:Lerp(Move,true).X",
        "Move:Inverse().X",
        "CFrame.identity:VectorToWorldSpace(Stick).X",
        "CFrame.identity:ToObjectSpace(Move).X",
        "CFrame.identity:PointToObjectSpace(Move,Stick).X",
        "CFrame.identity:Inverse(Move).X",
    ] {
        assert!(
            Formula::parse(bad, &defaults)
                .and_then(|f| f.evaluate(None))
                .is_none(),
            "{bad}"
        );
    }
}

#[test]
fn multiline_graphs_resolve_locals_and_early_returns() {
    let lua = Lua::new();
    crate::rust_host::cframe::install(&lua).unwrap();
    crate::rust_host::numeric::install(&lua).unwrap();
    let defaults = serde_json::Map::from_iter([("Speed".into(), json!(2.))]);
    for text in [
        "local x = Speed / 8\nlocal y = math.clamp(x,0,1)\nreturn y*y",
        "local Speed = Speed+1; local Speed = Speed*2; return Speed",
        "local x,y,z=CFrame.Angles(.2,Speed,.4):ToOrientation() return x+y*2+z*3",
        "local _,yaw=CFrame.Angles(.2,Speed,.4):ToEulerAnglesYXZ() return yaw",
        "local axis,angle=CFrame.Angles(.1,Speed,.3):toAxisAngle() return axis.Y*angle",
        "local a,b,c,d,e,f,g,h,i,j,k,l=CFrame.Angles(0,Speed,0):GetComponents() return d+f+j+l",
        "local s,x,y,z=Speed,CFrame.Angles(.2,.4,.6):ToEulerAngles() return s+x+y+z",
        "local a,b=(CFrame.identity:ToOrientation()) return if b==nil then a else 1",
        "local a,b=CFrame.new(Speed,2,3):PointToWorldSpace(Vector3.zero,Vector3.one) return a.X+b.Y",
        "local a,b,c=CFrame.Angles(0,Speed,0):VectorToObjectSpace(Vector3.one,Vector3.xAxis,Vector3.zAxis) return a.X+b.Z+c.X",
        "local a,b=CFrame.Angles(0,Speed,0):ToObjectSpace(CFrame.identity,CFrame.new(1,2,3)) return a.X+b.Z",
        "local a,b,c=CFrame.new(Speed,2,3):toWorldSpace(CFrame.identity,CFrame.new(1,2,3)) return if c==nil then b.X else 0",
        "local a,b=(CFrame.identity:PointToObjectSpace(Vector3.one,Vector3.zero)) return if b==nil then a.X else 0",
        "local a,b=CFrame.new(Speed,2,3):PointToWorldSpace() return if b==nil then a.X else 0",
        "local a,b=Speed,Speed+1 local a,b=b,a return a-b",
        "local f=CFrame.new(Speed,2,3)*CFrame.Angles(.2,.3,.4) return CFrame.new(f:GetComponents()).RightVector.X",
        "local f=CFrame.Angles(.2,Speed,.4) return CFrame.fromOrientation(f:ToOrientation()).LookVector.X",
        "local f=CFrame.Angles(.2,Speed,.4) return CFrame.fromAxisAngle(f:ToAxisAngle()).UpVector.Z",
        "local f=CFrame.Angles(.2,Speed,.4) return Vector3.new(f:ToOrientation()).Y",
        "local f=CFrame.new(Speed,2,3) local a,b=f:PointToObjectSpace(f:PointToWorldSpace(Vector3.one,Vector3.yAxis)) return b.X+a.Y",
        "local f=CFrame.new(Speed,2,3) local a,b=f:PointToObjectSpace((f:PointToWorldSpace(Vector3.one,Vector3.yAxis))) return if b==nil then a.Y else 9",
        "local f=CFrame.new(Speed,2,3) local a,b=f:PointToObjectSpace(f:PointToWorldSpace(Vector3.one,Vector3.yAxis),Vector3.zero) return b.X",
        "local i,f=math.modf(-Speed-.75) return i+2*f",
        "local m,e=math.frexp(-Speed) return m+e",
        "return math.ldexp(math.frexp(Speed+1e-310))",
        "return math.max(CFrame.new(Speed,2,3):GetComponents())",
        "return math.abs(math.modf(-Speed-.75))",
        "return math.pow(2,math.modf(Speed+.5))",
        "return math.min(10,math.modf(-Speed-.75))",
        "local x = Speed > 2\nif x then return 1 elseif Speed==2 then return .5 else return 0 end",
        "if Speed == 0 then return 8 end\nlocal v=16/Speed\nreturn v",
        "local state=if Speed>2 then 'fast' else 'slow'\nreturn if state=='slow' then 0 else Speed",
    ] {
        let formula = Formula::parse(text, &defaults).unwrap_or_else(|| panic!("{text}"));
        for speed in [0., 2., 6., 11.] {
            lua.globals().set("Speed", speed).unwrap();
            let expected = lua.load(text).eval::<f64>().unwrap();
            assert_eq!(
                formula.evaluate(Some(&lua.globals())),
                Some(expected),
                "{text}"
            );
        }
    }
    assert_eq!(
        Formula::parse("local a=Speed/2\nif a>0 then a else 0 end", &defaults)
            .unwrap()
            .evaluate(None),
        Some(1.)
    );
    for bad in [
        "local x=x+1 return x",
        "local if=2 return 1",
        "local x=2",
        "local x=1 x=4 return x",
        "if true then local x=3 return x end",
        "if true then return 1 end",
        "if true then return 1 elseif false then 2 else 3",
    ] {
        assert!(Formula::parse(bad, &defaults).is_none(), "{bad}");
    }
}

#[test]
fn conditional_graph_inputs_match_luau_and_skip_inactive_branches() {
    let lua = Lua::new();
    let defaults = serde_json::Map::from_iter([
        ("Speed".into(), json!(3.)),
        ("Grounded".into(), json!(true)),
        ("Mode".into(), json!("walk")),
        ("order".into(), json!(4.)),
    ]);
    let params = lua.create_table().unwrap();
    for (mode, grounded, speed) in [("walk", true, 3.), ("run", false, 12.), ("stop", true, 0.)] {
        params.set("Mode", mode).unwrap();
        params.set("Grounded", grounded).unwrap();
        params.set("Speed", speed).unwrap();
        params.set("order", 4.).unwrap();
        for source in [
            "if Speed > 10 then 2 elseif Speed >= 2 then 1 else 0",
            "Grounded and Speed or 100",
            "if not Grounded or Mode == 'stop' then 0 else Speed / 2",
            "if Speed ~= 0 and 10 / Speed > 1 then 3 else 5",
            "if Mode == 'walk' and Grounded == true then order else -1",
            "if false and 1/0 then 3 else 0 or 4",
            "if nil or not false and Speed <= 4 then 7 else 9",
            "if Speed < 2 + 1 then (if Grounded then 8 else 4) else 5",
        ] {
            let expected = lua
                .load(format!("return {source}"))
                .set_environment(params.clone())
                .eval::<f64>()
                .unwrap();
            let formula = Formula::parse(source, &defaults).unwrap_or_else(|| panic!("{source}"));
            assert_eq!(formula.evaluate(Some(&params)), Some(expected), "{source}");
        }
    }
    for bad in [
        "if true then 1",
        "if then 1 else 2",
        "false or",
        "if true then 1 else unknown()",
    ] {
        assert!(Formula::parse(bad, &defaults).is_none());
    }
}

#[test]
fn numeric_graph_formulas_reject_invalid_inputs_and_bound_work() {
    let defaults = serde_json::Map::from_iter([("rate".into(), json!(3.))]);
    let parse = |s: &str| Formula::parse(s, &defaults);
    assert_eq!(
        parse("-rate + 3 * (4 - 1) / 2").unwrap().evaluate(None),
        Some(1.5)
    );
    for invalid in [
        "",
        "missing",
        "rate()",
        "rate; 0",
        "math.clamp(1,2)",
        "2 +",
        "1..0",
    ] {
        assert!(parse(invalid).is_none(), "{invalid}");
    }
    assert!(parse(&format!("{}1{}", "(".repeat(40), ")".repeat(40))).is_none());
    assert!(parse(&format!("{}1", "1+".repeat(100))).is_none());
    for invalid in ["rate/0", "math.clamp(rate, 5, 1)"] {
        assert!(parse(invalid).unwrap().evaluate(None).is_none());
    }
}

#[test]
fn graph_text_combines_defaults_and_runtime_strings_with_bounded_growth() {
    let lua = Lua::new();
    let defaults = serde_json::Map::from_iter([
        ("Mode".into(), json!("walk")),
        ("Suffix".into(), json!("!")),
    ]);
    let text="local state = 'state_'..Mode..Suffix\nreturn if state == 'state_walk!' then 1 elseif state == 'state_run!' then 2 else 0";
    let f = Formula::parse(text, &defaults).unwrap();
    assert_eq!(f.evaluate(None), Some(1.));
    let params = lua.create_table().unwrap();
    params.set("Mode", "run").unwrap();
    assert_eq!(f.evaluate(Some(&params)), Some(2.));
    params.set("Suffix", "?").unwrap();
    assert_eq!(f.evaluate(Some(&params)), Some(0.));
    let doubled = format!(
        "local s='a' {} return if s=='a' then 1 else 0",
        "local s=s..s;".repeat(20)
    );
    assert!(Formula::parse(&doubled, &defaults)
        .unwrap()
        .evaluate(None)
        .is_none());
    for bad in ["Mode..", "Mode...Suffix", "Mode..false"] {
        assert!(Formula::parse(bad, &defaults)
            .and_then(|f| f.evaluate(None))
            .is_none());
    }
}

#[test]
fn graph_number_guards_match_luau_without_exporting_nonfinite_rates() {
    let lua = Lua::new();
    let defaults = serde_json::Map::from_iter([("X".into(), json!(1.))]);
    let params = lua.create_table().unwrap();
    for expression in [
        "if math.isfinite(X) then 1 else 0",
        "if math.isnan(X) then 2 else 3",
        "if math.isinf(X) then 4 else 5",
        "if math.isfinite(1/X) then 1/X else 0",
        "if math.isnan(math.sqrt(X)) then 0 else 1",
        "if math.isinf(-math.huge) then math.clamp(X,-2,2) else 3",
        "if math.isnan(math.min(X,1)) then 0 else 1",
        "if math.isnan(math.max(1,X)) then 0 else 1",
        "math.sign(X)",
    ] {
        let expected = lua.load(format!("local X=...; return {expression}")).into_function().unwrap();
        let formula = Formula::parse(expression, &defaults).unwrap_or_else(|| panic!("{expression}"));
        for x in [0., -2., 4., f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            params.set("X", x).unwrap();
            let value = expected.call::<f64>(x).unwrap();
            assert_eq!(formula.evaluate(Some(&params)), value.is_finite().then_some(value), "{expression} at {x}");
        }
    }
    for expression in ["math.huge", "-math.huge", "math.clamp(0,0/0,2)", "math.clamp(1,0,0/0)", "0/0"] {
        assert_eq!(Formula::parse(expression, &defaults).unwrap().evaluate(None), None);
    }
}

#[test]
fn graph_noise_matches_luau_at_cell_edges_and_runtime_coordinates() {
    let lua = Lua::new();
    let defaults = serde_json::Map::from_iter([("X".into(), json!(0.))]);
    let params = lua.create_table().unwrap();
    for expression in ["math.noise(X)", "math.noise(X,-2.75)", "math.noise(X,nil,.125)",
        "math.noise(X,.2345,X/3)", "math.noise(math.modf(X))"] {
        let expected = lua.load(format!("local X=...; return {expression}")).into_function().unwrap();
        let formula = Formula::parse(expression, &defaults).unwrap();
        for x in [-1234567.875, -256.25, -1.00001, -0.75, 0., 0.125, 0.99999, 1., 255.875, 1e8+0.25] {
            params.set("X", x).unwrap();
            assert_eq!(formula.evaluate(Some(&params)), Some(expected.call::<f64>(x).unwrap()), "{expression} at {x}");
        }
    }
    assert!(Formula::parse("math.noise()", &defaults).is_none());
    assert!(Formula::parse("math.noise(nil)", &defaults).unwrap().evaluate(None).is_none());
}

#[test]
fn graph_math_matches_luau() {
    let lua = Lua::new();
    let defaults = serde_json::Map::new();
    for expression in [
        "-2^2 + 2^3^2",
        "2^-3",
        "-7%3 + 7%-3",
        "-9//2",
        "1.25e-2 + .5E+1",
        "math.lerp(-3, 9, .25)",
        "math.map(3, 1, 5, -2, 8)",
        "math.max(-3, math.min(1, 8, -1), -4)",
        "math.min(5)",
        "math.sqrt(math.abs(-9)) + math.round(-1.5) + math.sign(0)",
        "math.floor(-1.1) + math.ceil(2.3)",
        "math.sin(math.pi/2) + math.cos(0)",
        "math.deg(math.atan2(1, 1))",
        "math.pow(3, 2) + math.rad(90)",
        "math.log(8,2)+math.log10(100)+math.log(math.exp(2))",
        "math.sinh(.25)+math.cosh(.25)+math.tanh(.25)",
        "math.fmod(-7,3)+math.ldexp(1.25,-3)",
        "(math.modf(-2.75))",
    ] {
        let expected = lua
            .load(format!("return {expression}"))
            .eval::<f64>()
            .unwrap();
        let actual = Formula::parse(expression, &defaults)
            .unwrap()
            .evaluate(None)
            .unwrap();
        assert!(
            (actual - expected).abs() < 1e-12,
            "{expression}: {actual} vs {expected}"
        );
    }
    for invalid in [
        "math.min()",
        "math.abs(1,2)",
        "math.max(1,)",
        "math.random()",
        "1e+",
        "2^^2",
    ] {
        assert!(Formula::parse(invalid, &defaults).is_none(), "{invalid}");
    }
    for invalid in ["math.sqrt(-1)", "3%0", "2//0", "math.map(1,0,0,1,2)"] {
        assert!(Formula::parse(invalid, &defaults)
            .unwrap()
            .evaluate(None)
            .is_none());
    }
}

pub(super) struct Formula(Vec<Op>);
enum Space { Frame, Point, Vector }
enum VectorMethod {
    Unary(fn(f32) -> f32),
    Min, Max, Angle, FuzzyEq, IsClose,
}
enum FrameParts { Euler(usize), OrderedEuler, AxisAngle, Matrix }
enum Op {
    EnumType(&'static str),
    EnumItem(&'static str, &'static str, i32),
    Unpack(FrameParts, usize),
    AngleBetween,
    Orthonormalize,
    Drop(usize),
    VectorCall(VectorMethod, usize),
    Direction(&'static str),
    VectorLimit(bool, usize),
    Space { kind: Space, invert: bool, count: usize, width: usize },
    Frame(FrameCtor, usize),
    Tuple(Tuple),
    Construct(Kind, bool),
    Member(&'static str),
    Dot,
    Cross,
    Interpolate,
    Local(usize),
    Return,
    Number(f64),
    Param(String, Json),
    Wire(usize),
    Input(Box<Formula>),
    Bool(bool),
    Nil,
    Text(String),
    Concat,
    Not,
    Compare(&'static str),
    Jump(usize),
    Branch(usize),
    Short(bool, usize),
    Neg,
    Binary(u8),
    SplitMath(fn(f64) -> [f64; 2], usize),
    UnaryMath(fn(f64) -> f64),
    NumberTest(fn(f64) -> bool),
    BinaryMath(fn(f64, f64) -> f64),
    Noise(usize),
    Lerp,
    Map,
    Clamp,
}

struct Parser<'a> {
    rest: &'a str,
    inputs: &'a [PoseLink],
    defaults: &'a serde_json::Map<String, Json>,
    code: Vec<Op>,
    locals: Vec<&'a str>,
    expandable: Option<(usize, usize)>,
}

impl Parser<'_> {
    fn frame(&mut self, depth: usize) -> Option<()> {
        if self.keyword("identity") {
            self.code.push(Op::Frame(FrameCtor::New, 0));
            return Some(());
        }
        let ctor = if self.keyword("new") {
            FrameCtor::New
        } else if self.keyword("Angles") || self.keyword("fromEulerAnglesXYZ") {
            FrameCtor::Angles
        } else if self.keyword("fromOrientation") || self.keyword("fromEulerAnglesYXZ") {
            FrameCtor::Orientation
        } else if self.keyword("fromEulerAngles") {
            FrameCtor::OrderedEuler
        } else if self.keyword("lookAt") {
            FrameCtor::LookAt
        } else if self.keyword("lookAlong") {
            FrameCtor::LookAlong
        } else if self.keyword("fromMatrix") {
            FrameCtor::Matrix
        } else if self.keyword("fromAxisAngle") {
            FrameCtor::AxisAngle
        } else if self.keyword("fromRotationBetweenVectors") {
            FrameCtor::Between
        } else {
            return None;
        };
        let n = self.arguments(depth)?;
        match (ctor, n) {
            (FrameCtor::New, 0 | 1 | 2 | 3 | 7 | 12)
            | (FrameCtor::Angles | FrameCtor::Orientation, 3)
            | (FrameCtor::OrderedEuler, 3 | 4)
            | (FrameCtor::LookAt | FrameCtor::LookAlong, 2 | 3)
            | (FrameCtor::Matrix, 3 | 4)
            | (FrameCtor::AxisAngle | FrameCtor::Between, 2) => self.code.push(Op::Frame(ctor, n)),
            _ => return None,
        }
        Some(())
    }

    fn constructor(&mut self, kind: Kind, depth: usize) -> Option<()> {
        if kind == Kind::V3 {
            let direction = if self.keyword("FromAxis") || self.keyword("fromAxis") {
                Some("Axis")
            } else if self.keyword("FromNormalId") || self.keyword("fromNormalId") {
                Some("NormalId")
            } else { None };
            if let Some(name) = direction {
                let count = self.arguments(depth)?;
                if count == 0 { return None; }
                if count > 1 { self.code.push(Op::Drop(count - 1)); }
                self.code.push(Op::Direction(name));
                return Some(());
            }
            let maximum = self.keyword("max");
            if maximum || self.keyword("min") {
                let count = self.arguments(depth)?;
                if count == 0 { return None; }
                self.code.push(Op::VectorLimit(maximum, count));
                return Some(());
            }
        }
        let rgb = kind == Kind::Color && self.keyword("fromRGB");
        if rgb || self.keyword("new") {
            let count = self.arguments(depth)?;
            if !rgb && count == 0 {
                self.code.push(Op::Tuple(Tuple(kind, [0.; 3])));
                return Some(());
            }
            if kind == Kind::V3 {
                if count > 3 { self.code.push(Op::Drop(count - 3)); }
                self.code.extend((count..3).map(|_| Op::Number(0.)));
            } else if count != kind.len() { return None; }
            self.code.push(Op::Construct(kind, rgb));
        } else {
            if kind == Kind::Color {
                return None;
            }
            let mut v = [0.; 3];
            if self.keyword("one") {
                v[..kind.len()].fill(1.);
            } else if !self.keyword("zero") {
                let axis = ["xAxis", "yAxis", "zAxis"][..kind.len()]
                    .iter()
                    .position(|s| self.keyword(s))?;
                v[axis] = 1.;
            }
            self.code.push(Op::Tuple(Tuple(kind, v)));
        }
        Some(())
    }

    // Initializers leave their result on the stack. Later reads duplicate
    // that slot, so a local is computed once and cannot mutate parameters.
    fn program(&mut self) -> Option<()> {
        loop {
            if self.keyword("local") {
                let mut names = Vec::new();
                loop {
                    self.rest = self.rest.trim_start();
                    let len = self
                        .rest
                        .bytes()
                        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                        .count();
                    let (name, rest) = self.rest.split_at(len);
                    if name.as_bytes().first()?.is_ascii_digit()
                        || self.locals.len() + names.len() >= 32
                        || matches!(
                            name,
                            "and"
                                | "break"
                                | "do"
                                | "else"
                                | "elseif"
                                | "end"
                                | "false"
                                | "for"
                                | "function"
                                | "if"
                                | "in"
                                | "local"
                                | "nil"
                                | "not"
                                | "or"
                                | "repeat"
                                | "return"
                                | "then"
                                | "true"
                                | "until"
                                | "while"
                        )
                    {
                        return None;
                    }
                    self.rest = rest;
                    names.push(name);
                    if !self.eat(",") { break; }
                }
                self.eat("=").then_some(())?;
                // All initializers see the old scope. Only a final bare
                // method call may supply more than one result.
                let mut count = 0;
                loop {
                    self.expandable = None;
                    self.expr(0, 0)?;
                    count += 1;
                    if !self.eat(",") { break; }
                }
                if count > names.len() {
                    self.code.push(Op::Drop(count - names.len()));
                } else if count < names.len() {
                    let extra = names.len() - count;
                    if self.expand(0, Some(1 + extra)) == 1 {
                        self.code.extend((0..extra).map(|_| Op::Nil));
                    }
                }
                self.locals.extend(names);
                self.eat(";");
            } else if self.keyword("if") {
                // At statement level an unmatched branch can fall through
                // to subsequent declarations or a final result.
                let mut requires_end = false;
                loop {
                    self.expr(0, 1)?;
                    self.keyword("then").then_some(())?;
                    let branch = self.code.len();
                    self.code.push(Op::Branch(0));
                    requires_end |= self.keyword("return");
                    self.expr(0, 1)?;
                    self.eat(";");
                    self.code.push(Op::Return);
                    self.code[branch] = Op::Branch(self.code.len());
                    if self.keyword("elseif") {
                        continue;
                    }
                    if self.keyword("else") {
                        requires_end |= self.keyword("return");
                        self.expr(0, 1)?;
                        self.eat(";");
                        if !self.keyword("end") && requires_end {
                            return None;
                        }
                        self.eat(";");
                        return Some(());
                    }
                    self.keyword("end").then_some(())?;
                    self.eat(";");
                    break;
                }
            } else {
                self.keyword("return");
                self.expr(0, 0)?;
                self.eat(";");
                return Some(());
            }
        }
    }

    fn keyword(&mut self, word: &str) -> bool {
        let Some(tail) = self.rest.trim_start().strip_prefix(word) else {
            return false;
        };
        if tail.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
            return false;
        }
        self.rest = tail;
        true
    }

    fn conditional(&mut self, depth: usize) -> Option<()> {
        if depth >= 32 {
            return None;
        }
        self.expr(0, depth + 1)?;
        self.keyword("then").then_some(())?;
        let branch = self.code.len();
        self.code.push(Op::Branch(0));
        self.expr(0, depth + 1)?;
        let exit = self.code.len();
        self.code.push(Op::Jump(0));
        self.code[branch] = Op::Branch(self.code.len());
        if self.keyword("elseif") {
            self.conditional(depth + 1)?;
        } else {
            self.keyword("else").then_some(())?;
            self.expr(0, depth + 1)?;
        }
        self.code[exit] = Op::Jump(self.code.len());
        Some(())
    }

    fn eat(&mut self, token: &str) -> bool {
        self.rest = self.rest.trim_start();
        if let Some(tail) = self.rest.strip_prefix(token) {
            self.rest = tail;
            true
        } else {
            false
        }
    }

    fn math(&mut self, depth: usize) -> Option<()> {
        let len = self
            .rest
            .bytes()
            .take_while(u8::is_ascii_alphanumeric)
            .count();
        let (name, rest) = self.rest.split_at(len);
        self.rest = rest;
        if matches!(name, "pi" | "huge") {
            self.code.push(Op::Number(if name == "pi" { std::f64::consts::PI } else { f64::INFINITY }));
            return Some(());
        }
        if matches!(name, "min" | "max") {
            self.eat("(").then_some(())?;
            let mut first = true;
            loop {
                self.expr(0, depth + 1)?;
                let last = self.eat(")");
                let width = if last { self.expand(depth + 1, None) } else { 1 };
                for _ in usize::from(first)..width {
                    // Luau keeps the left operand on ties and unordered comparisons.
                    self.code.push(Op::BinaryMath(if name == "min" {
                        |a,b| if b < a { b } else { a }
                    } else {
                        |a,b| if b > a { b } else { a }
                    }));
                }
                if last { return Some(()); }
                self.eat(",").then_some(())?;
                first = false;
            }
        }
        let count = self.arguments(depth)?;
        let (arity, op) = match name {
            "log" if count == 2 => {
                (
                    2,
                    Op::BinaryMath(|x, base| match base {
                        2. => x.log2(),
                        10. => x.log10(),
                        _ => x.log(base),
                    }),
                )
            }
            "log" => (1, Op::UnaryMath(f64::ln)),
            "log10" => (1, Op::UnaryMath(f64::log10)),
            "exp" => (1, Op::UnaryMath(f64::exp)),
            "sinh" => (1, Op::UnaryMath(f64::sinh)),
            "cosh" => (1, Op::UnaryMath(f64::cosh)),
            "tanh" => (1, Op::UnaryMath(f64::tanh)),
            "modf" => (1, Op::SplitMath(|x| [x.trunc(), if x.is_infinite() { 0f64.copysign(x) } else { x.fract().copysign(x) }], 1)),
            "frexp" => (1, Op::SplitMath(split_exponent, 1)),
            "fmod" => (2, Op::BinaryMath(|a, b| a % b)),
            "ldexp" => (2, Op::BinaryMath(scale_exponent)),
            "abs" => (1, Op::UnaryMath(f64::abs)),
            "sqrt" => (1, Op::UnaryMath(f64::sqrt)),
            "round" => (1, Op::UnaryMath(f64::round)),
            "floor" => (1, Op::UnaryMath(f64::floor)),
            "ceil" => (1, Op::UnaryMath(f64::ceil)),
            "sign" => (1, Op::UnaryMath(|x| if x > 0. { 1. } else if x < 0. { -1. } else { 0. })),
            "isnan" => (1, Op::NumberTest(f64::is_nan)),
            "isinf" => (1, Op::NumberTest(f64::is_infinite)),
            "isfinite" => (1, Op::NumberTest(f64::is_finite)),
            "sin" => (1, Op::UnaryMath(f64::sin)),
            "cos" => (1, Op::UnaryMath(f64::cos)),
            "tan" => (1, Op::UnaryMath(f64::tan)),
            "asin" => (1, Op::UnaryMath(f64::asin)),
            "acos" => (1, Op::UnaryMath(f64::acos)),
            "atan" => (1, Op::UnaryMath(f64::atan)),
            "deg" => (1, Op::UnaryMath(f64::to_degrees)),
            "rad" => (1, Op::UnaryMath(f64::to_radians)),
            "atan2" => (2, Op::BinaryMath(f64::atan2)),
            "pow" => (2, Op::BinaryMath(f64::powf)),
            "noise" if count > 0 => (count.min(3), Op::Noise(count.min(3))),
            "clamp" => (3, Op::Clamp),
            "lerp" => (3, Op::Lerp),
            "map" => (5, Op::Map),
            _ => return None,
        };
        if count != arity {
            // Fixed-arity math ignores surplus returns from a trailing call.
            // Keep rejecting explicitly supplied extra arguments.
            if count < arity { return None; }
            let width = self.expand(depth + 1, None);
            if count - arity >= width { return None; }
            self.expand(depth + 1, Some(width - (count - arity)));
        }
        if matches!(op, Op::SplitMath(..)) {
            self.expandable = Some((depth, self.code.len()));
        }
        self.code.push(op);
        Some(())
    }

    fn space(&mut self, depth: usize) -> Option<()> {
        let inverse = self.keyword("Inverse") || self.keyword("inverse");
        let (kind, invert) = if inverse {
            (Space::Frame, true)
        } else {
            let (_, _, kind, invert) = [
                ("ToWorldSpace", "toWorldSpace", Space::Frame, false),
                ("ToObjectSpace", "toObjectSpace", Space::Frame, true),
                ("PointToWorldSpace", "pointToWorldSpace", Space::Point, false),
                ("PointToObjectSpace", "pointToObjectSpace", Space::Point, true),
                ("VectorToWorldSpace", "vectorToWorldSpace", Space::Vector, false),
                ("VectorToObjectSpace", "vectorToObjectSpace", Space::Vector, true),
            ].into_iter().find(|(a,b,_,_)| self.keyword(a) || self.keyword(b))?;
            (kind, invert)
        };
        let count = self.arguments(depth)?;
        if inverse && count != 0 { return None; }
        self.expandable = Some((depth, self.code.len()));
        self.code.push(Op::Space { kind, invert, count, width: 1 });
        Some(())
    }

    // Only a bare call at the end of a list expands. Parentheses and
    // operators change the depth or leave a different instruction last.
    fn expand(&mut self, depth: usize, requested: Option<usize>) -> usize {
        if self.expandable != Some((depth, self.code.len().saturating_sub(1))) {
            return 1;
        }
        let (width, natural) = match self.code.last_mut() {
            Some(Op::Unpack(parts, width)) => (width, match parts {
                FrameParts::Euler(_) | FrameParts::OrderedEuler => 3,
                FrameParts::AxisAngle => 2,
                FrameParts::Matrix => 12,
            }),
            Some(Op::Space { count, width, .. }) => (width, (*count).max(1)),
            Some(Op::SplitMath(_, width)) => (width, 2),
            _ => return 1,
        };
        *width = requested.unwrap_or(natural);
        *width
    }

    fn arguments(&mut self, depth: usize) -> Option<usize> {
        self.eat("(").then_some(())?;
        let mut count = 0;
        if !self.eat(")") {
            loop {
                self.expr(0, depth + 1)?;
                count += 1;
                if self.eat(")") {
                    count += self.expand(depth + 1, None) - 1;
                    break;
                }
                self.eat(",").then_some(())?;
            }
        }
        Some(count)
    }

    fn vector_method(&mut self) -> Option<VectorMethod> {
        use VectorMethod::*;
        [
            ("Abs", Unary(f32::abs)),
            ("Floor", Unary(f32::floor)),
            ("Ceil", Unary(f32::ceil)),
            ("Sign", Unary(|x| if x > 0. { 1. } else if x < 0. { -1. } else { 0. })),
            ("Min", Min), ("Max", Max), ("Angle", Angle),
            ("FuzzyEq", FuzzyEq), ("isClose", IsClose),
        ].into_iter().find(|(name, _)| self.keyword(name)).map(|(_, op)| op)
    }

    fn expr(&mut self, min: u8, depth: usize) -> Option<()> {
        if depth >= 32 || self.code.len() >= 128 {
            return None;
        }
        self.rest = self.rest.trim_start();
        if self.keyword("if") {
            self.conditional(depth)?;
        } else if self.keyword("not") {
            self.expr(7, depth + 1)?;
            self.code.push(Op::Not);
        } else if self.keyword("true") {
            self.code.push(Op::Bool(true));
        } else if self.keyword("false") {
            self.code.push(Op::Bool(false));
        } else if self.keyword("nil") {
            self.code.push(Op::Nil);
        } else if self.rest.starts_with(['"', '\'']) {
            let quote = self.rest.as_bytes()[0] as char;
            let mut text = String::new();
            let mut chars = self.rest[1..].chars();
            loop {
                let c = chars.next()?;
                if c == quote {
                    break;
                }
                text.push(match c {
                    '\\' => match chars.next()? {
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        c @ ('\\' | '\'' | '"') => c,
                        _ => return None,
                    },
                    '\r' | '\n' => return None,
                    _ => c,
                });
            }
            self.rest = chars.as_str();
            self.code.push(Op::Text(text));
        } else if self.eat("-") {
            self.expr(7, depth + 1)?;
            self.code.push(Op::Neg);
        } else if self.eat("(") {
            self.expr(0, depth + 1)?;
            self.eat(")").then_some(())?;
        } else if self.eat("math.") {
            self.math(depth)?;
        } else if self.eat("Enum.") {
            let len = self.rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
            let kind = enums::catalog_type(&self.rest[..len])?;
            self.rest = &self.rest[len..];
            if !self.rest.trim_start().starts_with("..") && self.eat(".") {
                let (name, value) = enums::catalog_iter(kind)?.find(|(name, _)| self.keyword(name))?;
                self.code.push(Op::EnumItem(kind, name, value));
            } else {
                self.code.push(Op::EnumType(kind));
            }
        } else if self.eat("CFrame.") {
            self.frame(depth)?;
        } else if self.eat("Vector3.") {
            self.constructor(Kind::V3, depth)?;
        } else if self.eat("Vector2.") {
            self.constructor(Kind::V2, depth)?;
        } else if self.eat("Color3.") {
            self.constructor(Kind::Color, depth)?;
        } else {
            let first = *self.rest.as_bytes().first()?;
            let numeric = first.is_ascii_digit() || first == b'.';
            let len = self
                .rest
                .bytes()
                .take_while(|b| {
                    if numeric {
                        b.is_ascii_digit() || *b == b'.'
                    } else {
                        b.is_ascii_alphanumeric() || *b == b'_'
                    }
                })
                .count();
            if len == 0 {
                return None;
            }
            let mut len = len;
            if numeric && self.rest[len..].starts_with(['e', 'E']) {
                len += 1;
                if self.rest[len..].starts_with(['+', '-']) {
                    len += 1;
                }
                len += self.rest[len..]
                    .bytes()
                    .take_while(u8::is_ascii_digit)
                    .count();
            }
            let (token, rest) = self.rest.split_at(len);
            self.rest = rest;
            self.code.push(if numeric {
                let n = token.parse::<f64>().ok()?;
                Op::Number(n.is_finite().then_some(n)?)
            } else if let Some(slot) = self.locals.iter().rposition(|name| *name == token) {
                Op::Local(slot)
            } else if let Some(i) = self.inputs.iter().position(|link| link.name == token) {
                Op::Wire(i)
            } else {
                if matches!(
                    token,
                    "then" | "elseif" | "else" | "and" | "or" | "local" | "return" | "end"
                ) {
                    return None;
                }
                let default = self.defaults.get(token)?;
                if !(default.is_number()
                    || default.is_boolean()
                    || default.is_string()
                    || Tuple::decode(default).is_some()
                    || enum_default(default).is_some()
                    || default.get("$cframe").is_some())
                {
                    return None;
                }
                Op::Param(token.to_owned(), default.clone())
            });
        }
        loop {
            if self.eat(":") {
                let parts = if self.keyword("ToOrientation") || self.keyword("toOrientation")
                    || self.keyword("ToEulerAnglesYXZ") || self.keyword("toEulerAnglesYXZ") {
                    Some(FrameParts::Euler(3))
                } else if self.keyword("ToEulerAnglesXYZ") || self.keyword("toEulerAnglesXYZ") {
                    Some(FrameParts::Euler(0))
                } else if self.keyword("ToEulerAngles") || self.keyword("toEulerAngles") {
                    Some(FrameParts::OrderedEuler)
                } else if self.keyword("ToAxisAngle") || self.keyword("toAxisAngle") {
                    Some(FrameParts::AxisAngle)
                } else if self.keyword("GetComponents") || self.keyword("components") {
                    Some(FrameParts::Matrix)
                } else { None };
                if let Some(parts) = parts {
                    let parts = match (parts, self.arguments(depth)?) {
                        (FrameParts::OrderedEuler, 0) => FrameParts::Euler(0),
                        (FrameParts::OrderedEuler, 1) => FrameParts::OrderedEuler,
                        (parts, 0) => parts,
                        _ => return None,
                    };
                    self.expandable = Some((depth, self.code.len()));
                    self.code.push(Op::Unpack(parts, 1));
                    continue;
                }
                if self.keyword("Orthonormalize") {
                    if self.arguments(depth)? != 0 { return None; }
                    self.code.push(Op::Orthonormalize);
                    continue;
                }
                let method = if self.keyword("Dot") {
                    Op::Dot
                } else if self.keyword("AngleBetween") {
                    Op::AngleBetween
                } else if self.keyword("Cross") {
                    Op::Cross
                } else if self.keyword("Lerp") || self.keyword("lerp") {
                    Op::Interpolate
                } else if let Some(op) = self.vector_method() {
                    let count = self.arguments(depth)?;
                    self.code.push(Op::VectorCall(op, count));
                    continue;
                } else {
                    self.space(depth)?;
                    continue;
                };
                self.eat("(").then_some(())?;
                self.expr(0, depth + 1)?;
                if matches!(method, Op::Interpolate) {
                    self.eat(",").then_some(())?;
                    self.expr(0, depth + 1)?;
                }
                self.eat(")").then_some(())?;
                self.code.push(method);
                continue;
            }
            if self.rest.trim_start().starts_with("..") || !self.eat(".") {
                break;
            }
            let member = [
                "X",
                "Y",
                "Z",
                "Magnitude",
                "Unit",
                "R",
                "G",
                "B",
                "Position",
                "Rotation",
                "LookVector",
                "UpVector",
                "RightVector",
                "XVector",
                "YVector",
                "ZVector",
                "Name",
                "EnumType",
                "Value",
            ]
            .into_iter()
            .find(|m| self.keyword(m))?;
            self.code.push(Op::Member(member));
            if self.code.len() > 128 {
                return None;
            }
        }
        loop {
            self.rest = self.rest.trim_start();
            let is_or = min <= 1 && self.keyword("or");
            if is_or || (min <= 2 && self.keyword("and")) {
                let at = self.code.len();
                self.code.push(Op::Short(is_or, 0));
                self.expr(if is_or { 2 } else { 3 }, depth + 1)?;
                self.code[at] = Op::Short(is_or, self.code.len());
                continue;
            }
            if min <= 3 {
                if let Some(cmp) = ["==", "~=", "<=", ">=", "<", ">"]
                    .into_iter()
                    .find(|op| self.eat(op))
                {
                    self.expr(4, depth + 1)?;
                    self.code.push(Op::Compare(cmp));
                    continue;
                }
            }
            if min <= 4 && self.eat("..") {
                self.expr(4, depth + 1)?;
                self.code.push(Op::Concat);
                continue;
            }
            let Some(&op) = self.rest.as_bytes().first() else {
                break;
            };
            let priority = match op {
                b'+' | b'-' => 5,
                b'*' | b'/' | b'%' => 6,
                b'^' => 8,
                _ => break,
            };
            if priority < min {
                break;
            }
            let floor_div = self.rest.starts_with("//");
            self.rest = &self.rest[if floor_div { 2 } else { 1 }..];
            self.expr(if op == b'^' { priority } else { priority + 1 }, depth + 1)?;
            self.code.push(if floor_div {
                Op::BinaryMath(|a, b| (a / b).floor())
            } else {
                Op::Binary(op)
            });
        }
        Some(())
    }
}

// Improved Perlin noise uses the standard permutation and a 256-cell period.
// Quantize before finding the cell to match the embedded Luau VM.
fn noise(point: [f32; 3]) -> f64 {
    const P: [u8; 256] = [
        151, 160, 137, 91, 90, 15, 131, 13, 201, 95, 96, 53, 194, 233, 7, 225,
        140, 36, 103, 30, 69, 142, 8, 99, 37, 240, 21, 10, 23, 190, 6, 148,
        247, 120, 234, 75, 0, 26, 197, 62, 94, 252, 219, 203, 117, 35, 11, 32,
        57, 177, 33, 88, 237, 149, 56, 87, 174, 20, 125, 136, 171, 168, 68, 175,
        74, 165, 71, 134, 139, 48, 27, 166, 77, 146, 158, 231, 83, 111, 229, 122,
        60, 211, 133, 230, 220, 105, 92, 41, 55, 46, 245, 40, 244, 102, 143, 54,
        65, 25, 63, 161, 1, 216, 80, 73, 209, 76, 132, 187, 208, 89, 18, 169,
        200, 196, 135, 130, 116, 188, 159, 86, 164, 100, 109, 198, 173, 186, 3, 64,
        52, 217, 226, 250, 124, 123, 5, 202, 38, 147, 118, 126, 255, 82, 85, 212,
        207, 206, 59, 227, 47, 16, 58, 17, 182, 189, 28, 42, 223, 183, 170, 213,
        119, 248, 152, 2, 44, 154, 163, 70, 221, 153, 101, 155, 167, 43, 172, 9,
        129, 22, 39, 253, 19, 98, 108, 110, 79, 113, 224, 232, 178, 185, 112, 104,
        218, 246, 97, 228, 251, 34, 242, 193, 238, 210, 144, 12, 191, 179, 162, 241,
        81, 51, 145, 235, 249, 14, 239, 107, 49, 192, 214, 31, 181, 199, 106, 157,
        184, 84, 204, 176, 115, 121, 50, 45, 127, 4, 150, 254, 138, 236, 205, 93,
        222, 114, 67, 29, 24, 72, 243, 141, 128, 195, 78, 66, 215, 61, 156, 180,
    ];
    let cell = point.map(|x| (x.floor() % 256.) as i32);
    let [x,y,z] = point.map(|v| v-v.floor());
    let [u,v,w] = [x,y,z].map(|t| t*t*t*(t*(t*6.-15.)+10.));
    let hash = |i:i32| i32::from(P[(i & 255) as usize]);
    let mix = |a:f32,b:f32,t:f32| a + (b-a)*t;
    let corner = |i:i32,j:i32,k:i32| {
        let h = hash(hash(hash(cell[0]+i)+cell[1]+j)+cell[2]+k) & 15;
        let (dx,dy,dz) = (x-i as f32, y-j as f32, z-k as f32);
        let a = if h < 8 { dx } else { dy };
        let b = match h { 0..=3 => dy, 12 | 14 => dx, _ => dz };
        (if h & 1 == 0 { a } else { -a }) + (if h & 2 == 0 { b } else { -b })
    };
    let row = |j,k| mix(corner(0,j,k),corner(1,j,k),u);
    let plane = |k| mix(row(0,k),row(1,k),v);
    f64::from(mix(plane(0),plane(1),w))
}

fn split_exponent(x: f64) -> [f64; 2] {
    if x == 0. || !x.is_finite() { return [x, 0.]; }
    // Normalize subnormals exactly before extracting the biased exponent.
    let (value, offset) = if x.is_subnormal() { (x * (1u64 << 52) as f64, 52) } else { (x, 0) };
    let bits = value.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i32 - 1022 - offset;
    let mantissa = f64::from_bits((bits & !(0x7ff << 52)) | (1022 << 52));
    [mantissa, exponent as f64]
}

// Split large powers into normal factors so a tiny input can still be
// scaled up, or a large input down, without overflowing the factor itself.
fn scale_exponent(mut x: f64, exponent: f64) -> f64 {
    let mut n = (exponent as i32).clamp(-2200, 2200);
    while n > 1023 {
        x *= 2f64.powi(1023);
        n -= 1023;
    }
    while n < -1022 {
        x *= 2f64.powi(-969);
        n += 969;
    }
    x * 2f64.powi(n)
}

impl Formula {
    pub(super) fn connected(graph: &LocalGraph, wire: &PoseLink) -> Option<Self> {
        Self::resolve(graph, wire, &mut Vec::new(), &mut 128)
    }

    fn resolve(graph: &LocalGraph, wire: &PoseLink, path: &mut Vec<usize>, budget: &mut usize) -> Option<Self> {
        let output = graph.outputs.get(wire.source?.checked_sub(graph.nodes.len())?)?;
        let index = output.parent;
        if path.len() >= 12 || path.contains(&index) { return None; }
        let producer = graph.nodes.get(index)?;
        let ty = producer.properties.get("NodeType")?["$enum"]["value"].as_i64()?;
        if enums::catalog_name("AnimationValueNodeType", ty)? != "Expression" { return None; }
        let start = graph.links.partition_point(|link| link.target < index);
        let end = graph.links.partition_point(|link| link.target <= index);
        let inputs = &graph.links[start..end];
        let mut formula = Self::compile(producer.attributes.get("Expression")?.as_str()?, &graph.defaults, inputs)?;
        // Charge every use, including repeated references to shared branches.
        *budget = budget.checked_sub(formula.0.len())?;
        if !inputs.is_empty() {
            path.push(index);
            for op in &mut formula.0 {
                if let Op::Wire(i) = *op {
                    let input = &inputs[i];
                    if inputs[i+1..].iter().any(|other| other.name == input.name) { return None; }
                    *op = Op::Input(Box::new(Self::resolve(graph, input, path, budget)?));
                }
            }
            path.pop();
        }
        Some(formula)
    }

    #[cfg(test)]
    pub(super) fn parse(text: &str, defaults: &serde_json::Map<String, Json>) -> Option<Self> {
        Self::compile(text, defaults, &[])
    }

    fn compile(text: &str, defaults: &serde_json::Map<String, Json>, inputs: &[PoseLink]) -> Option<Self> {
        if text.len() > 2048 {
            return None;
        }
        let mut parser = Parser {
            rest: text,
            inputs,
            defaults,
            code: Vec::new(),
            locals: Vec::new(),
            expandable: None,
        };
        parser.program()?;
        (parser.rest.trim().is_empty() && parser.code.len() <= 128).then_some(Self(parser.code))
    }

    pub(super) fn evaluate(&self, params: Option<&mlua::Table>) -> Option<f64> {
        // Direct speed and position wires need no typed stack.
        match self.0.as_slice() {
            [Op::Number(v)] => return v.is_finite().then_some(*v),
            [Op::Param(key, default)] => {
                return match params {
                    None => default.as_f64(),
                    Some(p) => match p.raw_get::<Value>(key.as_str()).ok()? {
                        Value::Nil => default.as_f64(),
                        Value::Number(v) if v.is_finite() => Some(v),
                        Value::Integer(v) => Some(v as f64),
                        _ => None,
                    },
                }
            }
            // Expressions may guard nonfinite intermediates, but never
            // feed a nonfinite rate or weight into the animation engine.
            _ => self.run(params)?.number().filter(|v| v.is_finite()),
        }
    }

    pub(super) fn boolean(&self, params: Option<&mlua::Table>) -> Option<bool> {
        match self.run(params)? { Scalar::Bool(v) => Some(v), _ => None }
    }

    pub(super) fn text_index(&self, params: Option<&mlua::Table>, names: &std::collections::HashMap<String,usize>) -> Option<usize> {
        let lookup = |v:&[u8]| names.get(std::str::from_utf8(v).ok()?).copied();
        match self.run(params)? {
            Scalar::Text(v) => lookup(v),
            Scalar::Joined(v) => lookup(&v),
            Scalar::RuntimeText(v) => lookup(&v.as_bytes()),
            _ => None,
        }
    }

    fn run(&self, params: Option<&mlua::Table>) -> Option<Scalar<'_>> {
        self.run_bounded(params, &mut 16_384)
    }

    fn run_bounded(&self, params: Option<&mlua::Table>, text_budget: &mut usize) -> Option<Scalar<'_>> {
        use Scalar::*;
        let mut stack = [const { Nil }; 64];
        let mut n: usize = 0;
        let mut pc = 0;
        while let Some(op) = self.0.get(pc) {
            pc += 1;
            let value = match op {
                Op::Input(child) => child.run_bounded(params, text_budget)?,
                Op::Wire(_) => return None,
                Op::Local(slot) => stack[*slot].clone(),
                Op::Drop(count) => {
                    n = n.checked_sub(*count)?;
                    continue;
                }
                Op::AngleBetween => {
                    n = n.checked_sub(2)?;
                    let (Frame(a), Frame(b)) = (&stack[n], &stack[n+1]) else { return None };
                    let angle = cframe::angle_between(a.1.map(f64::from), b.1.map(f64::from));
                    Num(angle.is_finite().then_some(angle)?)
                }
                Op::Orthonormalize => {
                    n = n.checked_sub(1)?;
                    let Frame(f) = &stack[n] else { return None };
                    Frame(FrameData::from_frame(CFrameValue::new(
                        f.0.map(f64::from), cframe::orthonormalize(f.1.map(f64::from)),
                    ))?)
                }
                Op::SplitMath(split, width) => {
                    n = n.checked_sub(1)?;
                    let pair = split(stack[n].number()?);
                    let output = stack.get_mut(n..n + width)?;
                    output.fill(Nil);
                    for (slot, value) in output.iter_mut().zip(pair) {
                        *slot = Num(value);
                    }
                    n += width;
                    continue;
                }
                Op::EnumType(kind) => EnumType(kind),
                Op::EnumItem(kind, name, value) => EnumItem(kind, name, *value),
                Op::Unpack(parts, width) => {
                    let parts = if matches!(parts, FrameParts::OrderedEuler) {
                        n = n.checked_sub(1)?;
                        let EnumItem("RotationOrder", _, order @ 0..=5) = stack[n] else { return None };
                        &FrameParts::Euler(order as usize)
                    } else { parts };
                    n = n.checked_sub(1)?;
                    let Frame(f) = &stack[n] else { return None };
                    let f = *f;
                    let output = stack.get_mut(n..n + width)?;
                    output.fill(Nil);
                    match parts {
                        FrameParts::OrderedEuler => return None,
                        FrameParts::Euler(order) => {
                            let (x,y,z) = cframe::ordered_euler_xyz(f.1.map(f64::from), *order);
                            for (slot, v) in output.iter_mut().zip([x,y,z]) {
                                *slot = Num(v.is_finite().then_some(v)?);
                            }
                        }
                        FrameParts::AxisAngle => {
                            let (Value::Vector(v), angle) = cframe::to_axis_angle(&f.value()) else { return None };
                            let axis = [v.x(),v.y(),v.z()];
                            if !axis.iter().all(|x| x.is_finite()) || !angle.is_finite() { return None; }
                            output[0] = Components(Tuple(Kind::V3, axis));
                            if *width > 1 { output[1] = Num(angle); }
                        }
                        FrameParts::Matrix => {
                            for (slot, v) in output.iter_mut().zip(f.0.into_iter().chain(f.1)) {
                                *slot = Num(v as f64);
                            }
                        }
                    }
                    n += width;
                    continue;
                }
                Op::Tuple(v) => Components(*v),
                Op::Direction(kind) => {
                    n = n.checked_sub(1)?;
                    let by_name = |bytes: &[u8]| enums::cast_enum_name(kind, std::str::from_utf8(bytes).ok()?);
                    let index = match &stack[n] {
                        EnumItem(ty, _, value) if ty == kind => *value,
                        Num(value) => value.trunc() as i32,
                        Text(bytes) => by_name(bytes)?,
                        Joined(bytes) => by_name(bytes)?,
                        RuntimeText(text) => by_name(&text.as_bytes())?,
                        _ => return None,
                    };
                    let limit = if *kind == "Axis" { 3 } else { 6 };
                    if !(0..limit).contains(&index) { return None; }
                    let mut v = [0.; 3];
                    v[index as usize % 3] = if index < 3 { 1. } else { -1. };
                    Components(Tuple(Kind::V3, v))
                }
                Op::VectorLimit(maximum, count) => {
                    n = n.checked_sub(*count)?;
                    let Components(Tuple(Kind::V3, mut result)) = stack[n] else { return None };
                    let pick = if *maximum { f32::max } else { f32::min };
                    for arg in &stack[n + 1..n + count] {
                        let Components(Tuple(Kind::V3, v)) = arg else { return None };
                        for i in 0..3 { result[i] = pick(result[i], v[i]); }
                    }
                    Components(Tuple(Kind::V3, result))
                }
                Op::VectorCall(method, count) => {
                    n = n.checked_sub(*count + 1)?;
                    let args = &stack[n + 1..n + 1 + count];
                    match (&stack[n], method) {
                        (Components(receiver), _) => receiver.call(method, args)?,
                        (Frame(a), VectorMethod::FuzzyEq) => {
                            let Frame(b) = args.first()? else { return None };
                            let eps = match args.get(1) {
                                Some(v) => (v.number()? as f32).abs(),
                                None => 1e-5,
                            };
                            if eps > 0.1 { return None; }
                            Bool(cframe::fuzzy_eq(&a.value(), &b.value(), eps))
                        }
                        _ => return None,
                    }
                }
                Op::Space { kind, invert, count, width } => {
                    n = n.checked_sub(*count + 1)?;
                    let Frame(source) = &stack[n] else { return None };
                    let mut base = source.value();
                    if matches!(kind, Space::Frame) && *invert {
                        base = cframe::inverse(&base).ok()?;
                    }
                    let end = n + width;
                    if end > stack.len() { return None; }
                    // Write over the receiver, always one slot behind unread inputs.
                    // Validate even discarded arguments, but skip their transforms.
                    let results = (*count).max(1);
                    for i in 0..results {
                        let arg = (i < *count).then(|| &stack[n + 1 + i]);
                        stack[n + i] = match kind {
                            Space::Frame => {
                                let result = match arg {
                                    Some(Frame(_)) if i >= *width => continue,
                                    Some(Frame(f)) => cframe::compose_roblox(&base, &f.value()),
                                    None => base.clone(),
                                    _ => return None,
                                };
                                Frame(FrameData::from_frame(result)?)
                            }
                            Space::Point | Space::Vector => {
                                let v = match arg {
                                    Some(Components(Tuple(Kind::V3, v))) => v.map(f64::from),
                                    None => [0.; 3],
                                    _ => return None,
                                };
                                if i >= *width { continue; }
                                let mapped = cframe::map_space(&base, v, *invert, matches!(kind, Space::Point));
                                Components(Tuple(Kind::V3, mapped.map(|x| x as f32)))
                            }
                        };
                    }
                    if results < *width { stack[n + results..end].fill(Nil); }
                    n = end;
                    continue;
                }
                Op::Dot | Op::Cross => {
                    n = n.checked_sub(2)?;
                    let (Components(Tuple(kind, a)), Components(Tuple(other, b))) =
                        (&stack[n], &stack[n+1]) else { return None };
                    if kind != other || *kind == Kind::Color { return None; }
                    if matches!(op, Op::Dot) {
                        let dot = a[0]*b[0] + a[1]*b[1] + a[2]*b[2];
                        Num(dot.is_finite().then_some(dot as f64)?)
                    } else if *kind == Kind::V2 {
                        let cross = a[0]*b[1] - a[1]*b[0];
                        Num(cross.is_finite().then_some(cross as f64)?)
                    } else {
                        Components(Tuple(Kind::V3, [
                            a[1]*b[2] - a[2]*b[1],
                            a[2]*b[0] - a[0]*b[2],
                            a[0]*b[1] - a[1]*b[0],
                        ]))
                    }
                }
                Op::Interpolate => {
                    n = n.checked_sub(3)?;
                    let t = stack[n+2].number()? as f32;
                    if !t.is_finite() { return None; }
                    match (&stack[n], &stack[n+1]) {
                        (Frame(a), Frame(b)) => Frame(FrameData::from_frame(
                            cframe::lerp_frame(&a.value(), &b.value(), t)
                        )?),
                        (Components(Tuple(kind,a)), Components(Tuple(other,b))) if kind == other => {
                            Components(Tuple(*kind, std::array::from_fn(|i| a[i]+(b[i]-a[i])*t)))
                        }
                        _ => return None,
                    }
                }
                Op::Construct(kind, rgb) => {
                    n -= kind.len();
                    let mut v = [0.; 3];
                    for i in 0..kind.len() {
                        let x = stack[n + i].number()?;
                        v[i] = (if *rgb { x / 255. } else { x }) as f32;
                    }
                    Components(Tuple(*kind, v))
                }
                Op::Member(key) => {
                    n -= 1;
                    match &stack[n] {
                        Components(v) => v.member(key)?,
                        Frame(f) => f.member(key)?,
                        EnumItem(kind, name, value) => match *key {
                            "EnumType" => EnumType(kind),
                            "Name" => Text(name.as_bytes()),
                            "Value" => Num(*value as f64),
                            _ => return None,
                        },
                        _ => return None,
                    }
                }
                Op::Frame(ctor, count) => {
                    n -= count;
                    Frame(FrameData::construct(*ctor, &stack[n..n + count])?)
                }
                Op::Binary(op) if matches!(stack[n - 2], Frame(_)) => {
                    n -= 2;
                    let Frame(f) = &stack[n] else { return None };
                    f.binary(*op, &stack[n + 1])?
                }
                Op::Neg if matches!(stack[n - 1], Components(_)) => {
                    n -= 1;
                    let Components(Tuple(kind, v)) = stack[n] else {
                        return None;
                    };
                    if kind == Kind::Color {
                        return None;
                    }
                    Components(Tuple(kind, v.map(|x| -x)))
                }
                Op::Binary(op)
                    if matches!(stack[n - 2], Components(_))
                        || matches!(stack[n - 1], Components(_)) =>
                {
                    n -= 2;
                    Components(Tuple::binary(&stack[n], &stack[n + 1], *op)?)
                }
                Op::Return => return Some(std::mem::replace(&mut stack[n-1],Nil)),
                Op::Jump(to) => {
                    pc = *to;
                    continue;
                }
                Op::Branch(to) => {
                    n -= 1;
                    if !stack[n].truth() {
                        pc = *to;
                    }
                    continue;
                }
                Op::Short(test, to) => {
                    if stack[n - 1].truth() == *test {
                        pc = *to;
                    } else {
                        n -= 1;
                    }
                    continue;
                }
                Op::Bool(v) => Bool(*v),
                Op::Nil => Nil,
                Op::Text(v) => Text(v.as_bytes()),
                Op::Concat => {
                    n -= 2;
                    let a = &stack[n];
                    let b = &stack[n + 1];
                    let length = a.text_len()?.checked_add(b.text_len()?)?;
                    *text_budget = text_budget.checked_sub(length)?;
                    let mut bytes = Vec::with_capacity(length);
                    a.append_to(&mut bytes);
                    b.append_to(&mut bytes);
                    Joined(Rc::new(bytes))
                }
                Op::Param(key, default) => {
                    let param = match params {
                        Some(p) => p.raw_get::<Value>(key.as_str()).ok()?,
                        None => Value::Nil,
                    };
                    match param {
                        Value::Boolean(v) => Bool(v),
                        Value::String(v) => RuntimeText(v),
                        Value::Vector(v) => Components(Tuple(Kind::V3, [v.x(), v.y(), v.z()])),
                        Value::UserData(v) => {
                            use crate::rust_host::numeric::{Color3, Vector2};
                            if let Ok(t) = v.borrow::<Vector2>() {
                                Components(Tuple(Kind::V2, [t.x as f32, t.y as f32, 0.]))
                            } else if cframe::is_cframe(&v) {
                                Frame(FrameData::from_frame(cframe::userdata_value(&v).ok()?)?)
                            } else if let Some((kind, name, value)) = enums::item_parts(&v) {
                                EnumItem(kind, name, value)
                            } else {
                                let t = v.borrow::<Color3>().ok()?;
                                Components(Tuple(Kind::Color, [t.r as f32, t.g as f32, t.b as f32]))
                            }
                        }
                        Value::Integer(v) => Num(v as f64),
                        Value::Number(v) => Num(v),
                        Value::Nil => match default {
                            Json::String(s) => Text(s.as_bytes()),
                            Json::Bool(b) => Bool(*b),
                            Json::Object(_) if default.get("$cframe").is_some() => {
                                Frame(FrameData::from_frame(
                                    crate::rust_host::movement::cframe_from_json_lenient(default)
                                        .ok()?,
                                )?)
                            }
                            Json::Object(_) if default.get("$enum").is_some() => enum_default(default)?,
                            Json::Object(_) => Components(Tuple::decode(default)?),
                            _ => Num(default.as_f64()?),
                        },
                        _ => return None,
                    }
                }
                Op::Not => {
                    n -= 1;
                    Bool(!stack[n].truth())
                }
                Op::NumberTest(test) => {
                    n = n.checked_sub(1)?;
                    Bool(test(stack[n].number()?))
                }
                Op::Compare(cmp) => {
                    n -= 2;
                    let (a, b) = (&stack[n], &stack[n + 1]);
                    Bool(match *cmp {
                        "==" => a.equal(b),
                        "~=" => !a.equal(b),
                        "<" => a.number()? < b.number()?,
                        ">" => a.number()? > b.number()?,
                        "<=" => a.number()? <= b.number()?,
                        ">=" => a.number()? >= b.number()?,
                        _ => return None,
                    })
                }
                _ => {
                    let v = match op {
                        Op::Number(v) => *v,
                        Op::Neg => {
                            n -= 1;
                            -stack[n].number()?
                        }
                        Op::Binary(op) => {
                            n -= 2;
                            let (x, y) = (stack[n].number()?, stack[n + 1].number()?);
                            match op {
                                b'+' => x + y,
                                b'-' => x - y,
                                b'*' => x * y,
                                b'/' => x / y,
                                b'%' => x - (x / y).floor() * y,
                                b'^' => x.powf(y),
                                _ => return None,
                            }
                        }
                        Op::UnaryMath(f) => {
                            n -= 1;
                            f(stack[n].number()?)
                        }
                        Op::BinaryMath(f) => {
                            n -= 2;
                            f(stack[n].number()?, stack[n + 1].number()?)
                        }
                        Op::Noise(count) => {
                            n = n.checked_sub(*count)?;
                            let mut point = [0.;3];
                            for i in 0..*count {
                                if i != 0 && matches!(stack[n+i], Nil) { continue; }
                                point[i] = stack[n+i].number()? as f32;
                            }
                            noise(point)
                        }
                        Op::Lerp => {
                            n -= 3;
                            let (a, b, t) = (
                                stack[n].number()?,
                                stack[n + 1].number()?,
                                stack[n + 2].number()?,
                            );
                            if t == 1. {
                                b
                            } else {
                                a + (b - a) * t
                            }
                        }
                        Op::Map => {
                            n -= 5;
                            let s = &stack[n..];
                            s[3].number()?
                                + (s[0].number()? - s[1].number()?)
                                    * (s[4].number()? - s[3].number()?)
                                    / (s[2].number()? - s[1].number()?)
                        }
                        Op::Clamp => {
                            n -= 3;
                            let (lo, hi) = (stack[n+1].number()?, stack[n+2].number()?);
                            if lo.is_nan() || hi.is_nan() || lo > hi { return None; }
                            stack[n].number()?.clamp(lo, hi)
                        }
                        _ => return None,
                    };
                    Num(v)
                }
            };
            if let Components(Tuple(_, v)) = &value {
                if !v.iter().all(|x| x.is_finite()) {
                    return None;
                }
            }
            *stack.get_mut(n)? = value;
            n += 1;
        }
        Some(std::mem::replace(&mut stack[n-1],Nil))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    V2,
    V3,
    Color,
}
impl Kind {
    fn len(self) -> usize {
        if self == Kind::V2 {
            2
        } else {
            3
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Tuple(Kind, [f32; 3]);
impl Tuple {
    fn call(self, method: &VectorMethod, args: &[Scalar<'_>]) -> Option<Scalar<'static>> {
        use crate::rust_host::numeric;
        use Scalar::*;
        use VectorMethod::*;
        let Self(kind, mut a) = self;
        if kind == Kind::Color { return None; }
        let vector = |arg: &Scalar<'_>| match arg {
            Components(Tuple(k, v)) if *k == kind => Some(*v),
            _ => None,
        };
        match method {
            Unary(f) => a = a.map(f),
            Min | Max => {
                for arg in args {
                    let b = vector(arg)?;
                    for i in 0..kind.len() {
                        let keep = if matches!(method, Max) { b[i] < a[i] } else { b[i] > a[i] };
                        if !keep { a[i] = b[i]; }
                    }
                }
            }
            Angle => {
                let b = vector(args.first()?)?;
                let angle = if kind == Kind::V2 {
                    let signed = match args.get(1) {
                        None => false,
                        Some(Bool(s)) => *s,
                        _ => return None,
                    };
                    let xy = |v: [f32; 3]| [v[0] as f64, v[1] as f64];
                    numeric::angle2(xy(a), xy(b), signed)
                } else {
                    let axis = match args.get(1) {
                        None => None,
                        Some(v) => Some(vector(v)?),
                    };
                    numeric::angle3(a, b, axis)
                };
                return angle.is_finite().then_some(Num(angle));
            }
            FuzzyEq | IsClose => {
                let b = vector(args.first()?)?;
                let eps = match args.get(1) {
                    Some(Num(e)) => e.abs(),
                    Some(_) if kind == Kind::V2 => return None,
                    _ => 1e-5,
                };
                if kind == Kind::V2 && (matches!(method, IsClose) || eps > 0.1) {
                    return None;
                }
                return Some(Bool((0..kind.len()).all(|i| {
                    numeric::fuzzy(a[i] as f64, b[i] as f64, eps)
                })));
            }
        }
        Some(Components(Self(kind, a)))
    }

    fn decode(value: &Json) -> Option<Self> {
        let (tag, data) = value.as_object()?.iter().next()?;
        let kind = match tag.as_str() {
            "$vector2" => Kind::V2,
            "$vector3" => Kind::V3,
            "$color3" => Kind::Color,
            _ => return None,
        };
        let data = data.as_array()?;
        if data.len() != kind.len() {
            return None;
        }
        let mut v = [0.; 3];
        for (i, x) in data.iter().enumerate() {
            v[i] = x.as_f64()? as f32;
        }
        Some(Self(kind, v))
    }
    fn member(self, key: &str) -> Option<Scalar<'static>> {
        let Self(kind, v) = self;
        if kind != Kind::Color && matches!(key, "Magnitude" | "Unit") {
            let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            if !length.is_finite() {
                return None;
            }
            if key == "Magnitude" {
                return Some(Scalar::Num(length as f64));
            }
            return Some(Scalar::Components(Self(kind, v.map(|x| x / length))));
        }
        let keys = if kind == Kind::Color {
            ["R", "G", "B"]
        } else {
            ["X", "Y", "Z"]
        };
        let index = keys[..kind.len()].iter().position(|&k| k == key)?;
        Some(Scalar::Num(v[index] as f64))
    }
    fn binary(a: &Scalar, b: &Scalar, op: u8) -> Option<Self> {
        use Scalar::*;
        let (kind, left, right) = match (a, b) {
            (Components(Self(k, a)), Components(Self(l, b))) if k == l => (*k, *a, *b),
            (Components(Self(k, a)), Num(b)) if matches!(op, b'*' | b'/') => {
                (*k, *a, [*b as f32; 3])
            }
            (Num(a), Components(Self(k, b))) if op == b'*' => (*k, [*a as f32; 3], *b),
            _ => return None,
        };
        if kind == Kind::Color {
            return None;
        }
        let mut v = [0.; 3];
        for i in 0..kind.len() {
            let (x, y) = (left[i], right[i]);
            v[i] = match op {
                b'+' => x + y,
                b'-' => x - y,
                b'*' => x * y,
                b'/' => x / y,
                _ => return None,
            };
        }
        Some(Self(kind, v))
    }
}

#[derive(Clone, Copy)]
enum FrameCtor {
    New,
    OrderedEuler,
    Angles,
    Orientation,
    LookAt,
    LookAlong,
    Matrix,
    AxisAngle,
    Between,
}

// Keep only float components, not the wire JSON carried by CFrameValue.
#[derive(Clone, Copy, PartialEq)]
struct FrameData([f32; 3], [f32; 9]);
impl FrameData {
    fn from_frame(f: CFrameValue) -> Option<Self> {
        let data = Self(f.position.map(|v| v as f32), f.rotation.map(|v| v as f32));
        (f.rotation_known && data.0.iter().chain(&data.1).all(|v| v.is_finite())).then_some(data)
    }
    fn value(&self) -> CFrameValue {
        CFrameValue::new(self.0.map(f64::from), self.1.map(f64::from))
    }
    fn construct(ctor: FrameCtor, args: &[Scalar]) -> Option<Self> {
        let vector = |a: &Scalar| match a {
            Scalar::Components(Tuple(Kind::V3, v)) => Some(*v),
            _ => None,
        };
        let mut numbers = [0.; 12];
        if args.len() >= 3 && matches!(ctor, FrameCtor::New | FrameCtor::Angles | FrameCtor::Orientation) {
            for (s, n) in args.iter().zip(&mut numbers) {
                *n = s.number()? as f32;
            }
        }
        let pos = [numbers[0], numbers[1], numbers[2]].map(f64::from);
        let frame = match ctor {
            FrameCtor::OrderedEuler => {
                let order = match args.get(3) {
                    None => 0,
                    Some(Scalar::EnumItem("RotationOrder", _, order @ 0..=5)) => *order as usize,
                    _ => return None,
                };
                cframe::ordered_euler(args[0].number()?, args[1].number()?, args[2].number()?, order).ok()?
            }
            FrameCtor::New => match args {
                [a] => CFrameValue::new(vector(a)?.map(f64::from), cframe::IDENTITY_ROT),
                [a, b] => CFrameValue::new(
                    vector(a)?.map(f64::from),
                    cframe::g3d_look_at(vector(a)?, vector(b)?),
                ),
                _ => CFrameValue::new(
                    pos,
                    match args.len() {
                        0 | 3 => cframe::IDENTITY_ROT,
                        7 => cframe::quat_matrix_new(numbers[3..7].try_into().ok()?),
                        12 => std::array::from_fn(|i| numbers[i + 3] as f64),
                        _ => return None,
                    },
                ),
            },
            FrameCtor::LookAt | FrameCtor::LookAlong => {
                let at = vector(args.first()?)?;
                let mut direction = vector(args.get(1)?)?;
                if matches!(ctor, FrameCtor::LookAt) {
                    direction = cframe::sub_f(direction, at);
                }
                let up = match args.get(2) {
                    Some(v) => vector(v)?,
                    None => [0., 1., 0.],
                };
                cframe::look_frame(at, direction, up)
            }
            FrameCtor::Matrix => cframe::from_matrix(
                vector(args.first()?)?,
                vector(args.get(1)?)?,
                vector(args.get(2)?)?,
                match args.get(3) {
                    Some(v) => Some(vector(v)?),
                    None => None,
                },
            ),
            FrameCtor::AxisAngle => cframe::from_axis_angle(
                vector(args.first()?)?, args.get(1)?.number()? as f32 as f64,
            ),
            FrameCtor::Between => CFrameValue::new(
                [0.; 3], cframe::rotation_between(vector(args.first()?)?, vector(args.get(1)?)?),
            ),
            FrameCtor::Angles | FrameCtor::Orientation => cframe::euler(
                pos[0],
                pos[1],
                pos[2],
                matches!(ctor, FrameCtor::Orientation),
            )
            .ok()?,
        };
        Self::from_frame(frame)
    }
    fn member(&self, key: &str) -> Option<Scalar<'static>> {
        use Scalar::*;
        let v = match key {
            "X" | "Y" | "Z" => {
                return Some(Num(self.0[(key.as_bytes()[0] - b'X') as usize] as f64))
            }
            "Rotation" => return Some(Frame(Self([0.; 3], self.1))),
            "Position" => self.0,
            "RightVector" | "XVector" => [self.1[0], self.1[3], self.1[6]],
            "UpVector" | "YVector" => [self.1[1], self.1[4], self.1[7]],
            "ZVector" => [self.1[2], self.1[5], self.1[8]],
            "LookVector" => [-self.1[2], -self.1[5], -self.1[8]],
            _ => return None,
        };
        Some(Components(Tuple(Kind::V3, v)))
    }
    fn binary(&self, op: u8, rhs: &Scalar) -> Option<Scalar<'static>> {
        use Scalar::*;
        match (op, rhs) {
            (b'*', Frame(b)) => Some(Frame(Self::from_frame(cframe::compose_roblox(
                &self.value(),
                &b.value(),
            ))?)),
            (b'*', Components(Tuple(Kind::V3, v))) => {
                let point = CFrameValue::new(v.map(f64::from), cframe::IDENTITY_ROT);
                let pos = cframe::compose_roblox(&self.value(), &point).position;
                Some(Components(Tuple(Kind::V3, pos.map(|n| n as f32))))
            }
            (b'+' | b'-', Components(Tuple(Kind::V3, v))) => {
                let p = std::array::from_fn(|i| {
                    if op == b'+' {
                        self.0[i] + v[i]
                    } else {
                        self.0[i] - v[i]
                    }
                });
                p.iter()
                    .all(|n| n.is_finite())
                    .then_some(Frame(Self(p, self.1)))
            }
            _ => None,
        }
    }
}

fn enum_default(default: &Json) -> Option<Scalar<'static>> {
    let body = default.get("$enum")?;
    let kind = enums::catalog_type(body.get("type")?.as_str()?)?;
    let value = body.get("value")?.as_i64()?;
    let name = enums::catalog_name(kind, value)?;
    Some(Scalar::EnumItem(kind, name, value as i32))
}

#[derive(Clone)]
enum Scalar<'a> {
    EnumType(&'static str),
    EnumItem(&'static str, &'static str, i32),
    Frame(FrameData),
    Components(Tuple),
    Nil,
    Bool(bool),
    Num(f64),
    Text(&'a [u8]),
    RuntimeText(mlua::LuaString),
    Joined(Rc<Vec<u8>>),
}
impl Scalar<'_> {
    fn text_len(&self) -> Option<usize> {
        match self {
            Self::Text(v) => Some(v.len()),
            Self::RuntimeText(v) => Some(v.as_bytes().len()),
            Self::Joined(v) => Some(v.len()),
            _ => None,
        }
    }
    fn append_to(&self, out: &mut Vec<u8>) {
        match self {
            Self::Text(v) => out.extend_from_slice(v),
            Self::RuntimeText(v) => out.extend_from_slice(&v.as_bytes()),
            Self::Joined(v) => out.extend_from_slice(v),
            _ => unreachable!(),
        }
    }
    fn number(&self) -> Option<f64> {
        if let Self::Num(n) = self {
            Some(*n)
        } else {
            None
        }
    }
    fn truth(&self) -> bool {
        !matches!(self, Self::Nil | Self::Bool(false))
    }
    fn equal(&self, other: &Self) -> bool {
        use Scalar::*;
        match (self, other) {
            (Nil, Nil) => true,
            (EnumType(a), EnumType(b)) => a == b,
            (EnumItem(a, _, x), EnumItem(b, _, y)) => a == b && x == y,
            (Frame(a), Frame(b)) => a == b,
            (Components(a), Components(b)) => a == b,
            (Bool(a), Bool(b)) => a == b,
            (Num(a), Num(b)) => a == b,
            (Text(a), Text(b)) => a == b,
            (Joined(a), Joined(b)) => a == b,
            (Joined(a), Text(b)) | (Text(b), Joined(a)) => a.as_slice() == *b,
            (Joined(a), RuntimeText(b)) | (RuntimeText(b), Joined(a)) => {
                a.as_slice() == b.as_bytes().as_ref()
            }
            (RuntimeText(a), RuntimeText(b)) => a == b,
            (Text(a), RuntimeText(b)) | (RuntimeText(b), Text(a)) => *a == b.as_bytes().as_ref(),
            _ => false,
        }
    }
}
