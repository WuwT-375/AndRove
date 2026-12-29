#pragma once
#include "Game.hpp"

// Таблица классов: что где лежит и как называется снаружи. Добавить свойство - одна строка, после этого оно само появится в скриптах, сети и сохранениях
namespace Frozen {

template <class E> inline constexpr int EnumId = -1;
template <> inline constexpr int EnumId<Material> = 0; template <> inline constexpr int EnumId<Shape> = 1; template <> inline constexpr int EnumId<Facing> = 2; template <> inline constexpr int EnumId<TextX> = 3; template <> inline constexpr int EnumId<TextY> = 4; template <> inline constexpr int EnumId<FlowTo> = 5; template <> inline constexpr int EnumId<SideX> = 6; template <> inline constexpr int EnumId<SideY> = 7;
template <> inline constexpr int EnumId<SortBy> = 8; template <> inline constexpr int EnumId<ViewBy> = 9; template <> inline constexpr int EnumId<Easing> = 10; template <> inline constexpr int EnumId<EaseWay> = 11; inline constexpr int KeyCodes = 12, InputTypes = 13, InputStates = 14;
inline const std::vector<EnumInfo>& Enums() {
    static const std::vector<EnumInfo> All = [] {
        EnumInfo M{"Material", {}}; for (auto& I : Materials) M.Items.push_back(I.Name.data());
        return std::vector<EnumInfo>{M, {"PartType", {"Block", "Ball", "Pyramid", "Tetrahedron", "Plane", "Cylinder", "Cone", "Wedge", "Octahedron", "Mesh"}}, {"NormalId", {"Right", "Top", "Back", "Left", "Bottom", "Front"}}, {"TextXAlignment", {"Left", "Center", "Right"}}, {"TextYAlignment", {"Top", "Center", "Bottom"}}, {"FillDirection", {"Vertical", "Horizontal"}},
            {"HorizontalAlignment", {"Left", "Center", "Right"}}, {"VerticalAlignment", {"Top", "Center", "Bottom"}}, {"SortOrder", {"LayoutOrder", "Name"}}, {"CameraType", {"Custom", "Scriptable", "Fixed"}}, {"EasingStyle", {"Linear", "Sine", "Quad", "Cubic", "Quart", "Quint", "Back", "Bounce", "Elastic", "Exponential", "Circular"}}, {"EasingDirection", {"In", "Out", "InOut"}},
            {"KeyCode", {"Unknown", "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z", "Zero", "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine", "Space", "Return", "Escape", "Backspace", "Tab", "LeftShift", "LeftControl", "LeftAlt", "Up", "Down", "Left", "Right", "Delete", "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12"}},
            {"UserInputType", {"None", "MouseButton1", "MouseButton2", "MouseMovement", "MouseWheel", "Touch", "Keyboard", "TextInput"}}, {"UserInputState", {"Begin", "Change", "End", "Cancel"}}}; }();
    return All;
}
template <class T> constexpr Kind KindOf() {
    if constexpr (std::is_enum_v<T>) return Kind::Choice; else if constexpr (std::is_same_v<T, bool>) return Kind::Flag; else if constexpr (std::is_arithmetic_v<T>) return Kind::Number; else if constexpr (std::is_same_v<T, std::string>) return Kind::Text; else if constexpr (std::is_same_v<T, Vec3>) return Kind::Vector; else if constexpr (std::is_same_v<T, Color>) return Kind::Tint;
    else if constexpr (std::is_same_v<T, Vec2>) return Kind::Point; else if constexpr (std::is_same_v<T, Frame>) return Kind::Place; else if constexpr (std::is_same_v<T, Dim>) return Kind::Dim; else if constexpr (std::is_same_v<T, Dim2>) return Kind::Dim2; else return Kind::Object;
}
inline bool Finite(Vec3 V) { return std::isfinite(V.X) && std::isfinite(V.Y) && std::isfinite(V.Z); }
inline bool TakeChoice(const Value& V, int Type, int& Out) { // Пункт перечисления: сам пункт, его имя или номер
    int I = -1; if (auto* C = std::get_if<Choice>(&V)) I = C->Type == Type ? C->Index : -1; else if (auto* S = std::get_if<std::string>(&V)) I = Enums()[Type].Find(*S); else if (auto* N = std::get_if<double>(&V)) I = *N >= 0 && *N < 1e6 ? (int)*N : -1;
    if (I < 0 || I >= (int)Enums()[Type].Items.size()) return false; Out = I; return true;
}
template <class T> bool Take(const Value& V, T& Out) { // Значение - в поле. false - тип не подошёл
    if constexpr (std::is_enum_v<T>) { int I; if (!TakeChoice(V, EnumId<T>, I)) return false; Out = T(I); return true; }
    else if constexpr (std::is_same_v<T, bool>) { auto* P = std::get_if<bool>(&V); if (P) Out = *P; return P; }
    else if constexpr (std::is_arithmetic_v<T>) { auto* P = std::get_if<double>(&V); if (!P || !std::isfinite(*P)) return false; Out = T(std::is_integral_v<T> ? std::clamp(*P, -2e9, 2e9) : *P); return true; }
    else if constexpr (std::is_same_v<T, Vec3>) { if (auto* P = std::get_if<Vec3>(&V)) Out = *P; else if (auto* C = std::get_if<Color>(&V)) Out = *C; else return false; return Finite(Out); }
    else if constexpr (std::is_same_v<T, Color>) { if (auto* C = std::get_if<Color>(&V)) Out = *C; else if (auto* P = std::get_if<Vec3>(&V)) Out = *P; else return false; return Finite(Out); }
    else if constexpr (std::is_same_v<T, Weak>) { Ref<Instance> R; if (!Take(V, R)) return false; Out = R; return true; }
    else if constexpr (std::is_same_v<T, Ref<Instance>>) { if (V.index() == 0) { Out = {}; return true; } auto* P = std::get_if<T>(&V); if (P) Out = *P; return P; }
    else { auto* P = std::get_if<T>(&V); if (P) Out = *P; return P; }
}
template <class T> Value Give(const T& X) { if constexpr (std::is_enum_v<T>) return Choice{(uint16_t)EnumId<T>, (int)X}; else if constexpr (std::is_same_v<T, bool>) return X; else if constexpr (std::is_arithmetic_v<T>) return double(X); else if constexpr (std::is_same_v<T, Weak>) return X ? Value(Ref<Instance>(X)) : Value(); else return X; }
template <class C, class T> C OwnerOf(T C::*); template <class C, class T> T FieldOf(T C::*);
template <auto M, class C = decltype(OwnerOf(M)), class T = decltype(FieldOf(M))> Property Field(const char* N, std::type_identity_t<void (*)(C&)> After = nullptr, uint8_t Flags = 0) { // Обычное поле класса
    return {N, KindOf<T>(), Flags, [](const Instance& I) { return Give(static_cast<const C&>(I).*M); }, [After](Instance& I, const Value& V) { T X; C& O = static_cast<C&>(I); if (!Take(V, X)) return false; if constexpr (std::is_same_v<T, Weak>) { if (O.*M == X.Get()) return false; } else if (O.*M == X) return false; O.*M = X; if (After) After(O); return true; }, std::is_enum_v<T> ? EnumId<T> : -1};
}
template <auto M, class T = decltype(FieldOf(M))> Property Solid(const char* N, float Low = -1e9f, float High = 1e9f, uint8_t Flags = 0) { // Поле части, которое лежит в физическом мире
    return {N, KindOf<T>(), Flags, [](const Instance& I) { return Give(static_cast<const Part&>(I).Look().*M); }, [=](Instance& I, const Value& V) { T X; Part& P = static_cast<Part&>(I); if (!Take(V, X)) return false; if constexpr (std::is_same_v<T, float>) X = std::clamp(X, Low, High); if constexpr (std::is_same_v<T, Vec3>) X = Max(Min(X, {High, High, High}), {Low, Low, Low}); if (P.Look().*M == X) return false; P.Change([&](Properties& Q) { Q.*M = X; }); return true; }};
}
template <class T> Instance* New(const ClassInfo& C) { return new T(C); }
template <class T, class Fn> Property Custom(const char* N, Kind K, Value (*Get)(const T&), Fn Set, uint8_t Flags = 0, int Enum = -1) { return {N, K, Flags, [Get](const Instance& I) { return Get(static_cast<const T&>(I)); }, [Set](Instance& I, const Value& V) { return Set(static_cast<T&>(I), V); }, Enum}; }

inline void LoadMesh(Part& P) { int M = P.Host->Assets.ModelOf(P.MeshName); bool Ok = M && P.Host->Assets.Models[M]->Ready; P.Change([&](Properties& Q) { Q.Kind = Ok ? Shape::Hull : Shape::Box, Q.Model = Ok ? M : 0; }); ++P.Host->SkinVersion; }
inline std::vector<ClassInfo> BuildClasses() {
    using P = Properties; const auto RO = Property::ReadOnly, Loc = Property::Local, Mot = Property::Motion, Hid = Property::Hidden; std::vector<ClassInfo> C;
    auto Add = [&](const char* N, const char* Base, Instance* (*Make)(const ClassInfo&), std::vector<Property> Own = {}, std::vector<const char*> Events = {}, bool Creatable = true) { C.push_back({N, Base, Make, Creatable, std::move(Own), std::move(Events)}); };
    auto Read = [&](const char* N, Kind K, std::function<Value(const Instance&)> Get) { return Property{N, K, uint8_t(RO | Loc), std::move(Get), nullptr}; };
    // ---------- Основа ----------
    Add("Instance", nullptr, New<Instance>, {Field<&Instance::Name>("Name"), Custom<Instance>("Parent", Kind::Object, [](const Instance& I) -> Value { return I.Parent() ? Value(Ref<Instance>(I.Parent())) : Value(); }, [](Instance& I, const Value& V) { Ref<Instance> To; return Take(V, To) && I.SetParent(To.Get()); }, Loc),
        Read("ClassName", Kind::Text, [](const Instance& I) { return std::string(I.Class.Name); }),
        Custom<Instance>("Attributes", Kind::Table, [](const Instance& I) -> Value { if (I.Extra.empty()) return {}; auto T = std::make_shared<Table>(); T->Fields = I.Extra; return T; }, [](Instance& I, const Value& V) { auto* T = std::get_if<std::shared_ptr<Table>>(&V); if (T && *T && (*T)->Fields == I.Extra) return false; if (T && *T) I.Extra = (*T)->Fields; else I.Extra.clear(); I.Fire("AttributeChanged", {std::string()}); return true; }, Hid)},
        {"Changed", "ChildAdded", "ChildRemoved", "DescendantAdded", "AncestryChanged", "Destroying", "AttributeChanged"}, false);
    Add("DataModel", "Instance", New<Instance>, {}, {}, false); Add("Folder", "Instance", New<Instance>); Add("Configuration", "Folder", New<Instance>);
    Add("Model", "Instance", New<Model>, {Field<&Model::Primary>("PrimaryPart")}); Add("Tool", "Model", New<Model>, {}, {"Activated", "Equipped", "Unequipped"});
    Add("Workspace", "Model", New<Model>, {Custom<Model>("Gravity", Kind::Number, [](const Model& I) -> Value { return double(-I.Host->Physics.GravityForce.Y); }, [](Model& I, const Value& V) { float G; if (!Take(V, G)) return false; G = std::clamp(G, -1e4f, 1e4f); if (I.Host->Physics.GravityForce.Y == -G) return false; I.Host->Physics.GravityForce = {0, -G, 0}; for (int B : I.Host->Physics.Ids()) if (I.Host->Physics.All()[B].Asleep) I.Host->Physics.Wake(B); return true; }),
        Custom<Model>("FallenPartsDestroyHeight", Kind::Number, [](const Model& I) -> Value { return (double)I.Host->Physics.KillHeight; }, [](Model& I, const Value& V) { return Take(V, I.Host->Physics.KillHeight); }, Loc), Read("CurrentCamera", Kind::Object, [](const Instance& I) -> Value { return Ref<Instance>(I.Host->View); }), Read("DistributedGameTime", Kind::Number, [](const Instance& I) -> Value { return I.Host->Clock; }), Read("Terrain", Kind::Object, [](const Instance& I) -> Value { return Ref<Instance>(I.Host->Land); })}, {}, false);
    // ---------- Части ----------
    auto Turn = [](Part& I, Frame F) { if (!Finite(F.Position) || std::max({std::fabs(F.Position.X), std::fabs(F.Position.Y), std::fabs(F.Position.Z)}) > 1e6f) return false; F.Rotation = F.Rotation.Unit(); if (I.Place() == F) return false; I.MoveTo(F); return true; };
    Add("BasePart", "Instance", New<Part>, {
        Custom<Part>("CFrame", Kind::Place, [](const Part& I) -> Value { return I.Place(); }, [Turn](Part& I, const Value& V) { Frame F; return Take(V, F) && Turn(I, F); }, Mot),
        Custom<Part>("Position", Kind::Vector, [](const Part& I) -> Value { return I.Look().Position; }, [Turn](Part& I, const Value& V) { Vec3 X; return Take(V, X) && Turn(I, {X, I.Look().Rotation}); }, Loc),
        Custom<Part>("Orientation", Kind::Vector, [](const Part& I) -> Value { return ToAngles(I.Look().Rotation); }, [Turn](Part& I, const Value& V) { Vec3 X; return Take(V, X) && Turn(I, {I.Look().Position, FromAngles(X)}); }, Loc),
        Custom<Part>("AssemblyLinearVelocity", Kind::Vector, [](const Part& I) -> Value { return I.Look().Velocity; }, [](Part& I, const Value& V) { Vec3 X; if (!Take(V, X) || I.Look().Velocity == X) return false; I.Change([&](P& Q) { Q.Velocity = X; }); return true; }, Mot),
        Custom<Part>("AssemblyAngularVelocity", Kind::Vector, [](const Part& I) -> Value { return I.Look().Spin; }, [](Part& I, const Value& V) { Vec3 X; if (!Take(V, X) || I.Look().Spin == X) return false; I.Change([&](P& Q) { Q.Spin = X; }); return true; }, Mot),
        Solid<&P::Size>("Size", .05f, 2048), Custom<Part>("Color", Kind::Tint, [](const Part& I) -> Value { return Color(I.Look().Color); }, [](Part& I, const Value& V) { Vec3 X; if (!Take(V, X) || I.Look().Color == X) return false; I.Change([&](P& Q) { Q.Color = X; }); return true; }),
        Solid<&P::Transparency>("Transparency", 0, 1), Solid<&P::Slipperiness>("Slipperiness", -4, 1), Solid<&P::Bounce>("Bounce", 0, 1), Solid<&P::Density>("Density", .001f, 100),
        Custom<Part>("Material", Kind::Choice, [](const Part& I) -> Value { return Choice{0, I.Look().Material}; }, [](Part& I, const Value& V) { int M; if (!TakeChoice(V, 0, M) || M == I.Look().Material) return false; I.Change([&](P& Q) { auto &Old = Materials[Q.Material], &New = Materials[M]; if (std::fabs(Q.Slipperiness - (1 - Old.Friction)) < 1e-4f) Q.Slipperiness = 1 - New.Friction; if (std::fabs(Q.Density - Old.Density) < 1e-4f && New.Density > 0) Q.Density = New.Density; Q.Material = (uint8_t)M; }); return true; }, 0, 0), // Вместе с материалом меняются его трение и плотность, если их не задавали вручную
        Field<&Part::Fixed>("Anchored", +[](Part& I) { I.Settle(); }), Solid<&P::Gravity>("GravityEnabled"), Solid<&P::Collide>("CanCollide"), Solid<&P::Query>("CanQuery"), Solid<&P::Shadow>("CastShadow"), Solid<&P::Upright>("Upright"),
        Custom<Part>("CanTouch", Kind::Flag, [](const Part& I) -> Value { return I.Look().Touch; }, [](Part& I, const Value& V) { bool X; if (!Take(V, X) || X == I.Look().Touch) return false; I.Change([&](P& Q) { Q.Touch = X; }); return true; }, Loc),
        Custom<Part>("CollisionGroup", Kind::Number, [](const Part& I) -> Value { return (double)I.Look().Team; }, [](Part& I, const Value& V) { int X; if (!Take(V, X) || X == I.Look().Team) return false; I.Change([&](P& Q) { Q.Team = uint8_t(X & 31); }); return true; }),
        Field<&Part::Hidden>("LocalTransparencyModifier", nullptr, Loc), Read("Mass", Kind::Number, [](const Instance& I) -> Value { auto& L = static_cast<const Part&>(I).Look(); return double(L.Density * L.Size.X * L.Size.Y * L.Size.Z * (L.Kind == Shape::Sphere ? .5236f : Hull::Get(L.Kind == Shape::Hull ? Shape::Box : L.Kind).Volume)); })}, {"Touched", "TouchEnded"}, false);

    #define MakePart(Extra) [](const ClassInfo& Info) -> Instance* { Part* I = new Part(Info); auto& O = *I->Own; O.Size = {4, 1, 2}, O.Color = {.639f, .635f, .647f}, O.Material = (int)Material::Plastic, O.Slipperiness = .7f, O.Density = .7f; Extra; return I; }
    Add("Part", "BasePart", MakePart(), {Custom<Part>("Shape", Kind::Choice, [](const Part& I) -> Value { return Choice{1, (int)I.Look().Kind}; }, [](Part& I, const Value& V) { int S; if (!TakeChoice(V, 1, S) || S == (int)I.Look().Kind || S == (int)Shape::Hull) return false; I.Change([&](P& Q) { Q.Kind = Shape(S); }); return true; }, 0, 1)});
    Add("WedgePart", "Part", MakePart(O.Kind = Shape::Wedge)); Add("SpawnLocation", "Part", MakePart((O.Size = {12, 1, 12}, I->Fixed = O.Anchored = true)));
    Add("MeshPart", "BasePart", MakePart(O.Size = (Vec3{1, 1, 1})), {Field<&Part::MeshName>("MeshId", +[](Part& I) { LoadMesh(I); }), Field<&Part::SkinName>("TextureID", +[](Part& I) { int S = I.Host->Assets.PictureOf(I.SkinName); I.Change([&](P& Q) { Q.Skin = (uint16_t)S; }); }), Read("MeshSize", Kind::Vector, [](const Instance& I) -> Value { int M = static_cast<const Part&>(I).Look().Model; return M ? I.Host->Assets.Models[M]->Data.Size : Vec3{}; })});
    #undef MakePart
    auto Joint = [](Weak Weld::*M) { return [M](Weld& W, const Value& V) { Ref<Instance> X; if (!Take(V, X) || (X && !X->IsA("BasePart")) || (W.*M).Get() == X.Get()) return false; W.Cut(); if (W.*M && W.A.Get() != W.B.Get()) std::erase(static_cast<Part*>((W.*M).Get())->Joints, &W); W.*M = X; if (X) { auto& J = static_cast<Part*>(X.Get())->Joints; if (std::find(J.begin(), J.end(), &W) == J.end()) J.push_back(&W); } W.Link(); return true; }; };
    Add("WeldConstraint", "Instance", New<Weld>, {Custom<Weld>("Rest", Kind::Place, [](const Weld& W) -> Value { return W.Rest; }, [](Weld& W, const Value& V) { Frame F; if (!Take(V, F) || !Finite(F.Position) || F == W.Rest) return false; W.Cut(), W.Rest = F, W.Told = true, W.Link(); return true; }, Hid), Custom<Weld>("Part0", Kind::Object, [](const Weld& W) -> Value { return Give(W.A); }, Joint(&Weld::A)), Custom<Weld>("Part1", Kind::Object, [](const Weld& W) -> Value { return Give(W.B); }, Joint(&Weld::B)), Field<&Weld::On>("Enabled", +[](Weld& W) { W.Link(); })});
    auto Reload = +[](Decal& D) { D.Load(); }; auto Repaint = +[](Decal& D) { ++D.Host->SkinVersion; };
    Add("Decal", "Instance", New<Decal>, {Field<&Decal::File>("Texture", Reload), Field<&Decal::Side>("Face", Repaint), Field<&Decal::Tint>("Color3", Repaint), Field<&Decal::Transparency>("Transparency", Repaint)});
    Add("Texture", "Decal", [](const ClassInfo& Info) -> Instance* { auto* D = new Decal(Info); D->TileU = D->TileV = 2; return D; }, {Field<&Decal::TileU>("StudsPerTileU", Repaint), Field<&Decal::TileV>("StudsPerTileV", Repaint)});
    Add("Light", "Instance", New<LightSource>, {Field<&LightSource::Tint>("Color"), Field<&LightSource::Brightness>("Brightness"), Field<&LightSource::Range>("Range"), Field<&LightSource::Shadows>("Shadows"), Field<&LightSource::On>("Enabled")}, {}, false);
    Add("PointLight", "Light", New<LightSource>); Add("SpotLight", "Light", New<LightSource>, {Field<&LightSource::Angle>("Angle"), Field<&LightSource::Side>("Face")});
    Add("Camera", "Instance", New<CameraView>, {Field<&CameraView::Place>("CFrame", nullptr, Loc), Field<&CameraView::Fov>("FieldOfView", nullptr, Loc), Field<&CameraView::By>("CameraType", nullptr, Loc), Field<&CameraView::Subject>("CameraSubject", nullptr, Loc)});
    Add("Lighting", "Instance", New<Sky>, {Field<&Sky::Hour>("ClockTime"), Field<&Sky::Brightness>("Brightness"), Field<&Sky::Ambient>("Ambient"), Field<&Sky::Fog>("FogColor"), Field<&Sky::Top>("SkyColor"), Field<&Sky::FogStart>("FogStart"), Field<&Sky::FogEnd>("FogEnd"), Field<&Sky::SunTint>("SunColor"), Field<&Sky::Shadows>("GlobalShadows")}, {}, false);
    Add("Terrain", "Instance", New<Landscape>, {Field<&Landscape::Water>("WaterColor"), Field<&Landscape::Clear>("WaterTransparency"), Field<&Landscape::Wave>("WaterWaveSize"), Field<&Landscape::WaveSpeed>("WaterWaveSpeed")}, {"Touched", "TouchEnded"}, false);
    // ---------- Игроки ----------
    Add("Players", "Instance", New<Instance>, {Read("LocalPlayer", Kind::Object, [](const Instance& I) -> Value { return I.Host->Me ? Value(Ref<Instance>(I.Host->Me)) : Value(); })}, {"PlayerAdded", "PlayerRemoving"}, false);
    Add("Player", "Instance", New<Player>, {Field<&Player::UserId>("UserId"), Field<&Player::Character>("Character")}, {"CharacterAdded", "CharacterRemoving"}, false);
    Add("Humanoid", "Instance", New<Humanoid>, {Custom<Humanoid>("Health", Kind::Number, [](const Humanoid& H) -> Value { return (double)H.Health; }, [](Humanoid& H, const Value& V) { float X; if (!Take(V, X) || X == H.Health) return false; H.Hurt(X); return true; }), Field<&Humanoid::Most>("MaxHealth"), Field<&Humanoid::Speed>("WalkSpeed"), Field<&Humanoid::Jump>("JumpPower"), Field<&Humanoid::Hip>("HipHeight"), Field<&Humanoid::Way>("MoveDirection", nullptr, Loc), Field<&Humanoid::Leap>("Jump", nullptr, Loc), Read("Grounded", Kind::Flag, [](const Instance& I) -> Value { return static_cast<const Humanoid&>(I).Grounded; })}, {"Died", "HealthChanged", "Jumping", "MoveToFinished"});
    // ---------- Службы, события и значения ----------
    for (const char* N : {"ReplicatedStorage", "ServerStorage", "ServerScriptService", "StarterGui", "PlayerGui", "Backpack", "StarterPlayer", "PlayerScripts"}) Add(N, "Instance", New<Instance>, {}, {}, false);
    Add("RunService", "Instance", New<Instance>, {}, {"Heartbeat", "Stepped", "RenderStepped"}, false); Add("UserInputService", "Instance", New<Instance>, {}, {"InputBegan", "InputChanged", "InputEnded"}, false); Add("TweenService", "Instance", New<Instance>, {}, {}, false); Add("Tween", "Instance", New<Tween>, {}, {"Completed"}, false);
    Add("RemoteEvent", "Instance", New<Instance>, {}, {"OnServerEvent", "OnClientEvent"}); Add("BindableEvent", "Instance", New<Instance>, {}, {"Event"});
    for (auto [N, V] : {std::pair<const char*, Value>{"BoolValue", false}, {"IntValue", 0.}, {"NumberValue", 0.}, {"StringValue", std::string()}, {"Vector3Value", Vec3{}}, {"CFrameValue", Frame{}}, {"Color3Value", Color()}, {"ObjectValue", Ref<Instance>()}})
        Add(N, "Instance", New<Holder>, {{"Value", Kind(V.index()), 0, [V](const Instance& I) { auto& H = static_cast<const Holder&>(I).Held; return H.index() == V.index() ? H : V; }, [V](Instance& I, const Value& X) { auto& H = static_cast<Holder&>(I).Held; if (X.index() != V.index() && !(X.index() == 0 && V.index() == (int)Kind::Object)) return false; Value N = X.index() ? X : V; if (H == N) return false; H = N; return true; }}});
    Add("LuaSourceContainer", "Instance", New<Script>, {Field<&Script::Source>("Source")}, {}, false); auto Toggle = +[](Script& S) { if (!S.Live) return; if (S.On) S.Host->Wire(S); else if (S.Running && S.Host->Scripts) S.Running = false, S.Host->Scripts->Stop(S); };
    Add("Script", "LuaSourceContainer", New<Script>, {Field<&Script::On>("Enabled", Toggle)}); Add("LocalScript", "Script", New<Script>); Add("ModuleScript", "LuaSourceContainer", New<Script>);
    // ---------- Интерфейс ----------
    auto G = +[](GuiObject& O) { O.Touch(); }; auto R = +[](GuiRule& O) { O.Touch(); }; auto At = Read("AbsolutePosition", Kind::Point, [](const Instance& I) -> Value { return static_cast<const GuiBase&>(I).At; }), Area = Read("AbsoluteSize", Kind::Point, [](const Instance& I) -> Value { return static_cast<const GuiBase&>(I).Area; });
    Add("GuiBase", "Instance", New<GuiBase>, {At, Area}, {}, false);
    Add("ScreenGui", "GuiBase", New<ScreenGui>, {Field<&ScreenGui::On>("Enabled", +[](ScreenGui& O) { O.Touch(); }), Field<&ScreenGui::Order>("DisplayOrder", +[](ScreenGui& O) { O.Touch(); })});
    auto B = +[](Billboard& O) { O.Touch(); }; Add("BillboardGui", "GuiBase", New<Billboard>, {Field<&Billboard::On>("Enabled", B), Field<&Billboard::OnTop>("AlwaysOnTop", B), Field<&Billboard::Size>("Size", B), Field<&Billboard::Offset>("StudsOffset", B), Field<&Billboard::Far>("MaxDistance", B), Field<&Billboard::Adornee>("Adornee", B)});
    Add("GuiObject", "GuiBase", New<GuiObject>, {Field<&GuiObject::Position>("Position", G), Field<&GuiObject::Size>("Size", G), Field<&GuiObject::Anchor>("AnchorPoint", G), Field<&GuiObject::Back>("BackgroundColor3", G), Field<&GuiObject::BackClear>("BackgroundTransparency", G), Field<&GuiObject::Border>("BorderSizePixel", G), Field<&GuiObject::Rim>("BorderColor3", G), Field<&GuiObject::Turn>("Rotation", G), Field<&GuiObject::Visible>("Visible", G), Field<&GuiObject::Clips>("ClipsDescendants", G), Field<&GuiObject::Active>("Active"), Field<&GuiObject::Z>("ZIndex", G), Field<&GuiObject::Layout>("LayoutOrder", G)}, {"InputBegan", "InputChanged", "InputEnded"}, false);
    Add("Frame", "GuiObject", New<GuiObject>); Add("ScrollingFrame", "GuiObject", [](const ClassInfo& Info) -> Instance* { auto* O = new GuiObject(Info); O->Clips = O->Active = true; return O; }, {Field<&GuiObject::Canvas>("CanvasSize", G), Field<&GuiObject::Scroll>("CanvasPosition", G), Field<&GuiObject::Bar>("ScrollBarThickness", G)});
    std::vector<Property> Text{Field<&GuiObject::Text>("Text", G), Field<&GuiObject::Ink>("TextColor3", G), Field<&GuiObject::InkClear>("TextTransparency", G), Field<&GuiObject::InkSize>("TextSize", G), Field<&GuiObject::Scaled>("TextScaled", G), Field<&GuiObject::Wrapped>("TextWrapped", G), Field<&GuiObject::AlignX>("TextXAlignment", G), Field<&GuiObject::AlignY>("TextYAlignment", G)};
    std::vector<Property> Picture{Field<&GuiObject::Image>("Image", +[](GuiObject& O) { O.Skin = O.Host->Mode == Role::Server ? 0 : O.Host->Assets.PictureOf(O.Image), O.Touch(); }), Field<&GuiObject::ImageTint>("ImageColor3", G), Field<&GuiObject::ImageClear>("ImageTransparency", G)};
    Add("TextLabel", "GuiObject", New<GuiObject>, Text); Add("ImageLabel", "GuiObject", New<GuiObject>, Picture); auto Press = [](const ClassInfo& Info) -> Instance* { auto* O = new GuiObject(Info); O->Active = true; return O; };
    Add("GuiButton", "GuiObject", Press, {}, {"Activated", "MouseButton1Click", "MouseButton1Down", "MouseButton1Up"}, false); Add("TextButton", "GuiButton", Press, Text); Add("ImageButton", "GuiButton", Press, Picture);
    Text.push_back(Field<&GuiObject::Hint>("PlaceholderText", G)); Add("TextBox", "GuiObject", Press, Text, {"Focused", "FocusLost"});
    Add("UICorner", "GuiBase", New<GuiRule>, {Field<&GuiRule::Corner>("CornerRadius", R)}); Add("UIStroke", "GuiBase", New<GuiRule>, {Field<&GuiRule::Tint>("Color", R), Field<&GuiRule::Thick>("Thickness", R), Field<&GuiRule::Clear>("Transparency", R)});
    Add("UIPadding", "GuiBase", New<GuiRule>, {Field<&GuiRule::Left>("PaddingLeft", R), Field<&GuiRule::Right>("PaddingRight", R), Field<&GuiRule::Top>("PaddingTop", R), Field<&GuiRule::Bottom>("PaddingBottom", R)}); Add("UIAspectRatioConstraint", "GuiBase", New<GuiRule>, {Field<&GuiRule::Aspect>("AspectRatio", R)});
    auto Row = [&](std::vector<Property> O) { O.push_back(Field<&GuiRule::Flow>("FillDirection", R)), O.push_back(Field<&GuiRule::SideH>("HorizontalAlignment", R)), O.push_back(Field<&GuiRule::SideV>("VerticalAlignment", R)), O.push_back(Field<&GuiRule::Sort>("SortOrder", R)); return O; };
    Add("UIListLayout", "GuiBase", New<GuiRule>, Row({Field<&GuiRule::Gap>("Padding", R)})); Add("UIGridLayout", "GuiBase", New<GuiRule>, Row({Field<&GuiRule::Cell>("CellSize", R), Field<&GuiRule::Between>("CellPadding", R)}));
    return C;
}
inline const std::vector<ClassInfo>& Classes() {
    static const std::vector<ClassInfo> All = [] {
        auto C = BuildClasses(); for (size_t I = 0; I < C.size(); ++I) {
            ClassInfo& T = C[I]; T.Id = (int)I; if (T.BaseName) for (size_t K = 0; K < I; ++K) if (std::string_view(C[K].Name) == T.BaseName) T.Base = &C[K], T.All = C[K].All, T.Index = C[K].Index;
            for (auto& P : T.Own) T.Index[P.Name] = (int)T.All.size(), T.All.push_back(&P);
            for (auto [Alias, Real] : {std::pair<const char*, const char*>{"Velocity", "AssemblyLinearVelocity"}, {"RotVelocity", "AssemblyAngularVelocity"}, {"Rotation", "Orientation"}, {"Disabled", "-"}}) if (auto It = T.Index.find(Real); It != T.Index.end() && !T.Index.count(Alias)) T.Index[Alias] = It->second; // Привычные старые имена
        }
        return C; }();
    return All;
}
inline const ClassInfo* FindClass(std::string_view N) { static const auto Map = [] { std::unordered_map<std::string_view, const ClassInfo*> M; for (auto& C : Classes()) M[C.Name] = &C; return M; }(); auto It = Map.find(N); return It == Map.end() ? nullptr : It->second; }

// ---------- Сохранение карты ----------
inline std::vector<uint8_t> Game::Save(Instance* From) const {
    Writer W; W.Raw(0x315A5246u); std::vector<Instance*> All; std::unordered_map<const Instance*, uint32_t> Id; auto Walk = [&](auto&& Self, Instance& I) -> void { Id[&I] = (uint32_t)All.size() + 1, All.push_back(&I); for (auto& C : I.Children()) if (!C->IsA("Player") && !C->IsA("Tween")) Self(Self, *C); }; Walk(Walk, From ? *From : *Root);
    W.Var(From ? 0 : Physics.Ground.All().size()); if (!From) for (auto& [K, C] : Physics.Ground.All()) { auto P = Physics.Ground.Pack(C->At); W.Raw(K), W.Var(P.size()), W.Bytes(P.data(), P.size()); }
    W.Var(All.size()); auto IdOf = [&](const Instance* I) { auto It = Id.find(I); return It == Id.end() ? 0u : It->second; };
    for (auto* I : All) { W.Text(I->Class.Name), W.Var(IdOf(I->Parent())); std::vector<int> P; for (size_t K = 0; K < I->Class.All.size(); ++K) { auto& Q = *I->Class.All[K]; if (Q.Set && !(Q.Flags & (Property::ReadOnly | Property::Local))) P.push_back((int)K); } W.Var(P.size()); for (int K : P) W.Text(I->Class.All[K]->Name), Write(W, I->GetAt(K), IdOf); }
    return std::move(W.Data);
}
inline bool Game::Load(const uint8_t* Data, size_t Size, Instance* To) {
    Reader R(Data, Size); if (R.Raw<uint32_t>() != 0x315A5246u) return false;
    for (size_t N = R.Var(); N-- && !R.Bad;) { uint64_t K = R.Raw<uint64_t>(); size_t L = R.Var(); if (L > R.Left()) return false; if (!Physics.Ground.Unpack(Terrain::FromKey(K), R.P, L)) return false; R.P += L; }
    size_t N = R.Var(); if (N > R.Left()) return false; std::vector<Ref<Instance>> All{{}}; std::vector<std::pair<Ref<Instance>, uint32_t>> Join; struct Later { Instance* I; int K; const uint8_t* At; }; std::vector<Later> Links;
    for (size_t I = 0; I < N && !R.Bad; ++I) {
        std::string Name = R.Text(100); uint32_t Up = (uint32_t)R.Var(); auto* C = FindClass(Name); Instance* Above = Up < All.size() ? All[Up].Get() : nullptr; Ref<Instance> O;
        if (!I && Name == "DataModel" && !To) O = Root; else if (C && !C->Creatable && Above) O = Above->FindOf(Name); // Службы уже есть: им только меняем свойства
        if (!O && C) O = C->Make(*C), O->Host = this, Join.push_back({O, Up});
        All.push_back(O); for (size_t P = R.Var(); P-- && !R.Bad;) { std::string K = R.Text(100); const uint8_t* At = R.P; Value V = Read(R, [](uint64_t) -> Instance* { return nullptr; }); if (!O) continue; int X = O->IndexOf(K); if (X < 0) continue; if (V.index() == (int)Kind::Object) Links.push_back({O.Get(), X, At}); else O->SetAt(X, V); }
    }
    if (R.Bad) return false;
    for (auto& [O, Up] : Join) if (Instance* Above = Up < All.size() && All[Up] ? All[Up].Get() : To ? To : Space; !Above->Live) O->SetParent(Above); // Сначала собираем ветки, потом целиком ставим в мир
    for (auto& L : Links) { Reader Q(L.At, size_t(R.End - L.At)); Value V = Read(Q, [&](uint64_t K) { return K < All.size() ? All[K].Get() : nullptr; }); L.I->SetAt(L.K, V); }
    for (auto& [O, Up] : Join) if (!O->Parent()) O->SetParent(Up < All.size() && All[Up] ? All[Up].Get() : To ? To : Space);
    return true;
}

} // namespace Frozen
