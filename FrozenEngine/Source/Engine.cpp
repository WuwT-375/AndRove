#include "../Include/Frozen.hpp"
#include "Controls.hpp"
#include "Network.hpp"
#include "Udp.hpp"
#ifndef FrozenNoGraphics
#include "SoftRenderer.hpp"
#include "Renderer.hpp"
#endif
#ifndef FrozenNoLuau
#include "Script.hpp"
#endif

namespace Frozen {

struct Engine::Core {
    Engine& E; Game G; Network N; Interface U; Controls K; Usage Last; float Wide = 1280, High = 720; Udp Net; bool Fonts = false;
#ifndef FrozenNoGraphics
    Renderer R; std::unique_ptr<SoftRenderer> Soft; bool Stale = false; // Stale - видеопамять надо освободить: переключали режим
#endif
#ifndef FrozenNoLuau
    std::unique_ptr<LuauHost> Host; std::unique_ptr<LuauApi> Guest;
#endif
    static double Now() { return std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now().time_since_epoch()).count(); }
    Core(Engine& E, const Settings& S) : E(E), G(Role((int)S.Kind)), N(G) {
        G.Physics.Threads = S.Threads;
#ifdef FrozenNoGraphics
        G.SetHeadless(true);
#else
        if (S.Headless) G.SetHeadless(true);
#endif
        Letters();
        G.Print = [this](const std::string& T, int L) { if (this->E.OnPrint) this->E.OnPrint(T, L); else std::fprintf(L ? stderr : stdout, "%s\n", T.c_str()); }; G.Assets.Request = [this](const std::string& Name) { if (this->E.OnRequest) this->E.OnRequest(Name); };
        N.Send = [this](int P, const uint8_t* D, size_t Z) { if (Net.Alive()) Net.Send(P, D, Z); else if (this->E.OnSend) this->E.OnSend(P, D, Z); }; N.Accept = [this](int P, const std::string& Name, double U, const std::string& Pass) { return !this->E.OnAccept || this->E.OnAccept(P, Name, U, Pass); }; N.Joined = [this](bool Ok, const std::string& Why) { if (this->E.OnJoined) this->E.OnJoined(Ok, Why); }; U.Keyboard = [this](bool Show, const std::string& T) { if (this->E.OnKeyboard) this->E.OnKeyboard(Show, T); };
#ifndef FrozenNoLuau
        if (S.Scripts) { Host = std::make_unique<LuauHost>(G), Host->Limit = S.ScriptMemory; Serve(Host->Api); }
#endif
    }
    void Letters() { if (!G.Headless && !Fonts) G.Assets.Text.AddSystem(), Fonts = true; } // Шрифты нужны только картинке
    ~Core() { G.Print = nullptr, G.Assets.Request = nullptr; }
#ifndef FrozenNoLuau
    void Serve(LuauApi& A) { A.KeyDown = [this](int C) { return C > 0 && C < (int)K.Keys.size() && K.Keys[C]; }, A.Pointer = [this] { return K.Pointer * (1 / U.Scale); }; }
#endif
    void Step(float Dt) {
        Dt = std::clamp(Dt, 0.f, .25f); double A = Now(); if (Net.Alive()) Net.Poll(A / 1000, [this](int P, const uint8_t* D, size_t Z) { N.Receive(P, D, Z); }); std::vector<Ref<Instance>> F; F.swap(G.Fresh); for (auto& S : F) if (auto& X = static_cast<Script&>(*S); G.Scripts && X.Live && X.On && !X.Running) G.Scripts->Start(X);
        if (G.Scripts) G.Scripts->Step(G.Clock, Dt);
#ifndef FrozenNoLuau
        if (Guest) Guest->Step(Dt), Guest->Tick();
#endif
        K.Move(G), G.Run->Fire("Stepped", {G.Clock, (double)Dt}); double B = Now(); G.Simulate(Dt); double C1 = Now(); G.Run->Fire("Heartbeat", {(double)Dt}); double D = Now(); N.Step(Dt); double Z = Now(); if (!G.Headless) K.Watch(G, Dt), K.Buttons(G); Last.Scripts = float(B - A + D - C1), Last.Physics = float(C1 - B), Last.Network = float(Z - D), Last.Whole = float(Now() - A);
    }
    void Input(const char* Event, int Type, int Code, Vec2 At, int State) { if (G.Input->Heard(Event)) { auto T = std::make_shared<Table>(); T->Fields = {{"UserInputType", Choice{InputTypes, Type}}, {"KeyCode", Choice{KeyCodes, Code}}, {"Position", Vec3{At.X, At.Y, 0}}, {"UserInputState", Choice{InputStates, State}}}; G.Input->Fire(Event, {T, false}); } }
};

Engine::Engine(const Settings& S) : C(std::make_unique<Core>(*this, S)) {} Engine::~Engine() = default;
void Engine::Step(float Dt) { C->Step(Dt); }
void Engine::SetHeadless(bool On) {
#ifndef FrozenNoGraphics
    if (On == C->G.Headless) return;
    C->G.SetHeadless(On), C->Stale = true, C->Letters();
    if (On) { // Кадр, раскладка интерфейса и кнопки на экране больше не нужны
        C->Soft = nullptr; auto Keep = std::move(C->U.Keyboard); const float Scale = C->U.Scale; C->U.Blur(C->G, false), C->U = Interface(), C->U.Keyboard = std::move(Keep), C->U.Scale = Scale;
        if (auto* Me = C->G.Me) if (auto* Up = Me->Find("PlayerGui")) if (Ref<Instance> S = Up->Find("TouchControls")) S->Destroy();
        C->Last.Render = C->Last.Prepare = C->Last.Terrain = 0;
    }
#else
    (void)On;
#endif
}
bool Engine::Headless() const { return C->G.Headless; }
void Engine::Advance(float Seconds, float Tick) {
    Tick = std::clamp(Tick, 1 / 1000.f, 1 / 20.f); if (!(Seconds > 0)) return;
    for (int64_t N = std::max<int64_t>(1, std::llround(double(Seconds) / Tick)); N > 0; --N) C->Step(Tick);
}
void Engine::Loop(float Rate, const std::function<bool(float)>& Each) {
    using Clock = std::chrono::steady_clock; const auto Pace = std::chrono::duration_cast<Clock::duration>(std::chrono::duration<double>(1 / std::clamp(Rate, 1.f, 1000.f)));
    for (auto Last = Clock::now(), Next = Last;;) {
        const auto Now = Clock::now(); const float Dt = std::chrono::duration<float>(Now - Last).count(); Last = Now; C->Step(Dt); if (Each && !Each(Dt)) return;
        Next = std::max(Next + Pace, Clock::now() - Pace); std::this_thread::sleep_until(Next); // Отстали - не гонимся дольше одного шага
    }
}
bool Engine::Draw(int W, int H, float Dt, unsigned Target) {
#ifndef FrozenNoGraphics
    if (C->Stale) C->Stale = false, C->R.Release(C->G);
    if (C->G.Headless) return false;
    C->Wide = (float)W, C->High = (float)H; C->G.Run->Fire("RenderStepped", {(double)Dt}); double A = Core::Now(); bool Done = C->R.Draw(C->G, C->U, W, H, Dt, Target); C->Last.Render = float(Core::Now() - A), C->Last.Prepare = Done ? C->R.Stats.Prepare : C->Last.Render, C->Last.Terrain = C->G.Ground.Stats.Milliseconds; return Done;
#else
    (void)W, (void)H, (void)Dt, (void)Target; return false;
#endif
}
bool Engine::Snapshot(int W, int H, uint8_t* Rgba) {
#ifndef FrozenNoGraphics
    if (!C->G.Headless) { if (!C->Soft) C->Soft = std::make_unique<SoftRenderer>(); C->Soft->Draw(C->G, C->U, W, H, Rgba); C->Last.Render = C->Soft->Stats.Milliseconds; return true; }
#endif
    if (Rgba && W > 0 && H > 0 && W <= 8192 && H <= 8192) std::memset(Rgba, 0, size_t(W) * H * 4);
    return false;
}
void Engine::ContextLost() {
#ifndef FrozenNoGraphics
    C->R.Reset(), C->Stale = false;
#endif
}
void Engine::Quality(float Scale, float Budget, bool Shadows, float Distance) {
#ifndef FrozenNoGraphics
    C->R.Scale = std::clamp(Scale, .3f, 1.f), C->R.Budget = Budget, C->R.Shadows = Shadows, C->R.Far = std::clamp(Distance, 50.f, 20000.f);
#else
    (void)Scale, (void)Budget, (void)Shadows, (void)Distance;
#endif
}
void Engine::InterfaceScale(float S) { C->U.Scale = std::clamp(S, .5f, 8.f), ++C->G.GuiVersion; }
Ref<Instance> Engine::Create(std::string_view N, Instance* P) { return C->G.Create(N, P); }
Instance* Engine::Service(std::string_view N) const { return C->G.Service(N); } Instance* Engine::Workspace() const { return C->G.Space; } Instance* Engine::LocalPlayer() const { return C->G.Me; }
void Engine::MoveMany(const std::vector<std::pair<Instance*, Frame>>& All) { std::vector<std::pair<Part*, Frame>> V; for (auto& [I, F] : All) if (I && I->IsA("BasePart")) V.push_back({static_cast<Part*>(I), F}); C->G.MoveMany(V); }
bool Engine::RayCast(Vec3 A, Vec3 W, Hit& Out, const std::vector<Instance*>& Ignore) const { RayHit H; RayFilter F; F.List = Ignore; if (!C->G.RayCast(A, W, H, F)) return false; Out = {H.What, H.Position, H.Normal, H.Distance, H.Kind}; return true; }
void Engine::Explode(Vec3 A, float R, float F, bool D) { C->G.Explode(A, R, F, D); }
bool Engine::Fire(Instance& E, const Values& V, bool Up, Instance* To) { if (E.IsA("BindableEvent")) { E.Fire("Event", V); return true; } if (!E.IsA("RemoteEvent") || (To && !To->IsA("Player"))) return false; if (Up) C->G.FireServer(E, V); else C->G.FireClient(E, static_cast<Player*>(To), V); return true; }
void Engine::SetOwner(Instance& P, Instance* To) { if (P.IsA("BasePart") && (!To || To->IsA("Player"))) C->G.SetOwner(static_cast<Part&>(P), static_cast<Player*>(To)); }
static void Dig(Game& G, Shape S, const Frame& F, Vec3 Z, Material M) { G.Physics.Ground.Fill(S, F, Z, M); float R = Length(Z); G.Physics.Disturb(F.Position - Vec3{R, R, R}, F.Position + Vec3{R, R, R}); }
void Engine::FillBlock(const Frame& F, Vec3 S, Material M) { Dig(C->G, Shape::Box, F, S, M); } void Engine::FillBall(Vec3 P, float R, Material M) { Dig(C->G, Shape::Sphere, {P, {}}, {R * 2, R * 2, R * 2}, M); } void Engine::FillCylinder(const Frame& F, float H, float R, Material M) { Dig(C->G, Shape::Cylinder, F, {R * 2, H, R * 2}, M); } void Engine::FillWedge(const Frame& F, Vec3 S, Material M) { Dig(C->G, Shape::Wedge, F, S, M); }
void Engine::WriteTerrain(int X, int Y, int Z, int Sx, int Sy, int Sz, const Material* K, const float* S) { if (Sx <= 0 || Sy <= 0 || Sz <= 0) return; std::vector<Voxel> V(size_t(Sx) * Sy * Sz); for (size_t I = 0; I < V.size(); ++I) V[I] = Voxel::Of(K[I], S ? S[I] : 1); C->G.Physics.Ground.Write({X, Y, Z}, {Sx, Sy, Sz}, V.data()); }
void Engine::ReadTerrain(int X, int Y, int Z, int Sx, int Sy, int Sz, Material* K, float* S) const { if (Sx <= 0 || Sy <= 0 || Sz <= 0) return; std::vector<Voxel> V(size_t(Sx) * Sy * Sz); C->G.Physics.Ground.Read({X, Y, Z}, {Sx, Sy, Sz}, V.data()); for (size_t I = 0; I < V.size(); ++I) { bool Wet = !V[I].Solid && V[I].Water; K[I] = Wet ? Material::Water : V[I].Kind; if (S) S[I] = (Wet ? V[I].Water : V[I].Solid) / 255.f; } }
void Engine::Generate(Vec3 C0, Vec3 S, unsigned Seed, float Sea) { C->G.Physics.Ground.Grow(C0, S, Seed, Sea); }
void Engine::ClearTerrain() { C->G.Physics.Ground.Clear(); }
bool Engine::Provide(const std::string& N, const void* D, size_t S) { return C->G.Assets.Provide(N, (const uint8_t*)D, S); } bool Engine::ProvidePixels(const std::string& N, int W, int H, const uint8_t* P) { return C->G.Assets.ProvidePixels(N, W, H, P); } bool Engine::AddFont(std::vector<uint8_t> F) { return C->G.Assets.Text.Add(std::move(F)); }
void Engine::SetImageDecoder(std::function<bool(const uint8_t*, size_t, int&, int&, std::vector<uint8_t>&)> F) { Image::Decoder = [F](const uint8_t* D, size_t N, Image& I) { return F(D, N, I.Width, I.Height, I.Data); }; }
bool Engine::Touch(int Id, int Phase, float X, float Y) { if (Phase == 0 && Id < 100) C->K.Show = true; if (C->U.Point(C->G, Id, Phase, X, Y)) return true; C->K.Touch(C->G, Id, Phase, X, Y, C->Wide, C->High); static const char* E[] = {"InputBegan", "InputChanged", "InputEnded"}; C->Input(E[std::clamp(Phase, 0, 2)], Id >= 100 ? Phase == 1 ? 3 : 1 : 5, 0, Vec2{X, Y} * (1 / C->U.Scale), Phase); return false; }
void Engine::Key(const char* Name, bool Down) { int K = Enums()[KeyCodes].Find(Name); if (K <= 0) return; if (C->U.Typing()) { if (Down) { if (!std::strcmp(Name, "Return")) C->U.Blur(C->G, true); else if (!std::strcmp(Name, "Backspace")) C->U.Type(C->G, "\b"); } return; } if (C->K.Keys[K] == Down) return; C->K.Key(K, Down), C->Input(Down ? "InputBegan" : "InputEnded", 6, K, {}, Down ? 0 : 2); }
void Engine::Wheel(float S) { if (C->K.On) C->K.Wheel(S); C->Input("InputChanged", 4, 0, {S, 0}, 1); } void Engine::Look(float X, float Y) { if (C->K.On) C->K.Turn(X, Y); } void Engine::Type(const std::string& T, bool W) { C->U.Type(C->G, T, W); } void Engine::Buttons(bool S) { C->K.Show = S; } void Engine::DefaultControls(bool On) { C->K.On = On; }
void Engine::Receive(int P, const uint8_t* D, size_t N) { C->N.Receive(P, D, N); } void Engine::Connect(const std::string& N, double U, const std::string& P) { C->N.Connect(N, U, P); } void Engine::Disconnect(int P) { C->N.Leave(P); } bool Engine::Ready() const { return C->G.Mode != Role::Client || C->N.Ready; } float Engine::Lag(int P) const { return C->N.Lag(P); }
bool Engine::Listen(int Port) { return C->Net.Listen(Port); } bool Engine::Dial(const std::string& Host, int Port, const std::string& N, double U, const std::string& P) { if (!C->Net.Dial(Host, Port)) return false; C->N.Connect(N, U, P); return true; }
Instance* Engine::Join(double U, const std::string& N) { Player* P = C->G.Join(U, N); if (C->G.AutoSpawn) C->G.Spawn(*P); return P; }
bool Engine::Run(const std::string& S, const std::string& N) {
#ifndef FrozenNoLuau
    if (C->Host) return C->Host->Run(S, N);
#endif
    (void)S, (void)N; return false;
}
void Engine::Bind(lua_State* L) {
#ifndef FrozenNoLuau
    C->Host = nullptr, C->Guest = std::make_unique<LuauApi>(C->G), C->Serve(*C->Guest), C->Guest->Bind(L);
#else
    (void)L;
#endif
}
std::vector<uint8_t> Engine::Save() const { return C->G.Save(); } bool Engine::Load(const void* D, size_t N) { return C->G.Load((const uint8_t*)D, N); } Game& Engine::Raw() { return C->G; }
Usage Engine::Report() const {
    Usage U = C->Last; auto& G = C->G; U.WorldBytes = G.Physics.Bytes(), U.TerrainBytes = G.Physics.Ground.Bytes(), U.SurfaceBytes = G.Ground.Bytes(), U.NetworkBytes = C->N.Bytes(), U.ContentBytes = G.Assets.Bytes(), U.Parts = (int)G.Physics.Ids().size(), U.Awake = G.Physics.Awake(); size_t S = 0; int N = 0; G.Root->Walk([&](Instance& I) { ++N, S += (I.IsA("BasePart") ? sizeof(Part) : I.IsA("GuiObject") ? sizeof(GuiObject) : sizeof(Instance) + 48) + 16 + I.Children().capacity() * 8 + (I.Name.capacity() > 15 ? I.Name.capacity() : 0); }); U.ObjectBytes = S, U.Objects = N;
#ifndef FrozenNoLuau
    if (C->Host) U.ScriptBytes = C->Host->Memory;
#endif
#ifndef FrozenNoGraphics
    U.RenderBytes = C->R.Bytes(), U.VideoBytes = C->R.Video(), U.Draws = C->R.Stats.Draws + C->R.Stats.ShadowDraws, U.Triangles = C->R.Stats.Triangles, U.PartsShown = C->R.Stats.Parts;
#endif
    return U;
}

// Приложение видит только объявления этих функций, поэтому им нужен свой код в библиотеке, даже если внутри движка они везде встроились
struct Anchors { decltype(&Enums) A = &Enums; decltype(&FindClass) B = &FindClass; decltype(&Instance::Changed) C = &Instance::Changed; decltype(&Instance::SetAttribute) D = &Instance::SetAttribute; decltype(&Instance::SetParent) E = &Instance::SetParent; decltype(&Instance::Destroy) F = &Instance::Destroy; decltype(&Instance::Clone) G = &Instance::Clone; };
extern const Anchors Needed; const Anchors Needed;

} // namespace Frozen
