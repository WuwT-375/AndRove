#pragma once
#include "Content.hpp"
#include "Object.hpp"
#include "Surface.hpp"
#include "World.hpp"

namespace Frozen {

enum class Role : uint8_t { Offline, Server, Client };
enum class Facing : uint8_t { Right, Top, Back, Left, Bottom, Front }; // Стороны части: +X, +Y, +Z, -X, -Y, -Z
enum class TextX : uint8_t { Left, Center, Right }; enum class TextY : uint8_t { Top, Center, Bottom }; enum class FlowTo : uint8_t { Vertical, Horizontal }; enum class SideX : uint8_t { Left, Center, Right }; enum class SideY : uint8_t { Top, Center, Bottom };
enum class SortBy : uint8_t { LayoutOrder, Name }; enum class ViewBy : uint8_t { Custom, Scriptable, Fixed }; enum class Easing : uint8_t { Linear, Sine, Quad, Cubic, Quart, Quint, Back, Bounce, Elastic, Exponential, Circular }; enum class EaseWay : uint8_t { In, Out, InOut };
inline Vec3 FacingAxis(Facing F) { float S = (int)F < 3 ? 1.f : -1.f; int A = (int)F % 3; return {A == 0 ? S : 0, A == 1 ? S : 0, A == 2 ? S : 0}; }
inline Quat FromAngles(Vec3 Degrees) { Vec3 R = Degrees * .017453293f; return Quat::FromAxis({0, 1, 0}, R.Y) * Quat::FromAxis({1, 0, 0}, R.X) * Quat::FromAxis({0, 0, 1}, R.Z); } // Порядок Y, X, Z
inline Vec3 ToAngles(Quat Q) { Mat3 M = Q.ToMatrix(); return Vec3{std::asin(std::clamp(-M.C.Y, -1.f, 1.f)), std::atan2(M.C.X, M.C.Z), std::atan2(M.A.Y, M.B.Y)} * 57.29578f; }

struct Weld; struct Part; struct Humanoid; struct Player;
struct Part : Instance { // Любая часть мира. Пока она в Workspace, свойства лежат прямо в физическом мире
    using Instance::Instance; int Body = -1; std::unique_ptr<Properties> Own = std::make_unique<Properties>(); std::vector<Weld*> Joints; std::string MeshName, SkinName; float Hidden = 0; // Own - свойства вне мира, Hidden - местная прозрачность
    bool Fixed = false, Remote = false; Weak Keeper; // Fixed - закреплена, Remote - её движение приходит по сети, Keeper - игрок, который считает её физику
    const Properties& Look() const; Frame Place() const { auto& L = Look(); return {L.Position, L.Rotation}; }
    template <class Fn> void Change(Fn&& Do); void MoveTo(const Frame& F); void Settle(); // Settle - передать физике, кто чем управляет
    void Scoped(bool, bool) override; void Listened(std::string_view E) override; void Copy(const Instance& B) override { *Own = static_cast<const Part&>(B).Look(); }
};
struct Weld : Instance { using Instance::Instance; Weak A, B; bool On = true, Joined = false, Told = false; Frame Rest; int Ia = -1, Ib = -1; void Link(); void Cut(); ~Weld() override; void Scoped(bool, bool) override { Link(); } }; // Rest - место второй части относительно первой. Клиент узнаёт его от сервера (Told): до прихода шва части могли разойтись
struct Model : Instance { using Instance::Instance; Weak Primary; };
struct Decal : Instance { using Instance::Instance; std::string File; Facing Side = Facing::Front; Color Tint; float Transparency = 0, TileU = 0, TileV = 0; int Skin = 0; ~Decal() override; void Scoped(bool, bool) override; void Load(); }; // Tile > 0 - узор повторяется каждые столько единиц
struct LightSource : Instance { using Instance::Instance; Color Tint; float Brightness = 1, Range = 16, Angle = 90; bool Shadows = false, On = true; Facing Side = Facing::Front; ~LightSource() override; void Scoped(bool, bool) override; };
struct CameraView : Instance { using Instance::Instance; Frame Place{{0, 20, 40}, {}}; float Fov = 70; ViewBy By = ViewBy::Custom; Weak Subject; };
struct Sky : Instance { using Instance::Instance; float Hour = 14, Brightness = 2, FogStart = 0, FogEnd = 4000; Color Ambient{.42f, .44f, .5f}, Fog{.78f, .86f, .93f}, Top{.28f, .52f, .86f}, SunTint{1, .96f, .88f}; bool Shadows = true; Vec3 Sun() const { float A = (Hour - 6) / 12 * 3.14159265f; return Normalize({std::cos(A), std::max(std::sin(A), .05f), .35f}); } }; // Освещение мира. Sun - направление на солнце
struct Landscape : Instance { using Instance::Instance; Color Water{.05f, .33f, .47f}; float Clear = .35f, Wave = .15f, WaveSpeed = 10; };
struct Holder : Instance { using Instance::Instance; Value Held; }; // IntValue, StringValue и другие
struct Script : Instance { using Instance::Instance; std::string Source; bool On = true, Running = false; void Scoped(bool, bool) override; };
struct Player : Instance { using Instance::Instance; double UserId = 0; int Peer = -1; Weak Character; float Wait = 0; bool Out = false; }; // Wait - сколько осталось до возрождения, Out - персонажа ещё не было
struct Humanoid : Instance { // Управляет персонажем: держит его над землёй, ведёт, поворачивает и подбрасывает
    using Instance::Instance; float Health = 100, Most = 100, Speed = 16, Jump = 50, Hip = 2; Vec3 Way; bool Leap = false, Grounded = false; float Air = 0; Vec3 Goal; bool Going = false; ~Humanoid() override; void Scoped(bool, bool) override; Part* Root() const; void Drive(float Dt); void Hurt(float To);
};
struct Tween : Instance { using Instance::Instance; Ref<Instance> Target; struct Track { int Index; Value From, To; }; std::vector<Track> Tracks; float Length = 1, Time = 0, Delay = 0; Easing Style = Easing::Quad; EaseWay Way = EaseWay::Out; int Repeat = 0; bool Back = false, Playing = false, Turned = false; };

// ---------- Интерфейс ----------
struct GuiBase : Instance { using Instance::Instance; Vec2 At, Area; void Touch(); void Adopted(Instance&, bool) override { Touch(); } void Scoped(bool, bool) override { Touch(); } }; // At, Area - место на экране в точках после раскладки
struct ScreenGui : GuiBase { using GuiBase::GuiBase; bool On = true; int Order = 0; };
struct Billboard : GuiBase { using GuiBase::GuiBase; bool On = true, OnTop = false; Dim2 Size{{0, 200}, {0, 50}}; Vec3 Offset; float Far = 1000; Weak Adornee; };
struct GuiObject : GuiBase { // Общее для всех видимых элементов
    using GuiBase::GuiBase; Dim2 Position, Size{{0, 100}, {0, 100}}; Vec2 Anchor; Color Back{.64f, .64f, .65f}, Rim{.1f, .1f, .1f}; float BackClear = 0, Turn = 0; int Border = 0, Z = 1, Layout = 0; bool Visible = true, Clips = false, Active = false; Vec2 Low, High; bool Down = false; // Low, High - видимая часть, Down - нажата
    std::string Text, Image; Color Ink{0, 0, 0}, ImageTint; float InkClear = 0, InkSize = 14, ImageClear = 0; bool Scaled = false, Wrapped = false, Focused = false; TextX AlignX = TextX::Center; TextY AlignY = TextY::Center; int Skin = 0; std::string Hint; // Текст и картинка
    Dim2 Canvas{{0, 0}, {2, 0}}; Vec2 Scroll; int Bar = 8; // Прокрутка
    bool Button() const { return IsA("GuiButton"); }
};
struct GuiRule : GuiBase { // Правила раскладки: углы, обводка, отступы, список, сетка, пропорции
    using GuiBase::GuiBase; Dim Corner{0, 8}, Left, Right, Top, Bottom, Gap; Color Tint{0, 0, 0}; float Thick = 1, Clear = 0, Aspect = 1; FlowTo Flow = FlowTo::Vertical; SideX SideH = SideX::Left; SideY SideV = SideY::Top; SortBy Sort = SortBy::LayoutOrder; Dim2 Cell{{0, 100}, {0, 100}}, Between{{0, 5}, {0, 5}};
};

struct RayHit { Instance* What = nullptr; Vec3 Position, Normal; float Distance = 0; Material Kind = Material::Air; };
struct RayFilter { std::vector<Instance*> List; bool Include = false, Water = false, Solid = false; }; // List - кого пропускать (или, с Include, кого только и видеть), Water - останавливаться на воде, Solid - только то, что сталкивается
struct Runtime { virtual ~Runtime() = default; virtual void Start(Script&) = 0; virtual void Stop(Script&) = 0; virtual void Step(double Now, float Dt) = 0; }; // Исполнитель скриптов

class Game {
public:
    Role Mode; World Physics; Content Assets; Surface Ground; Runtime* Scripts = nullptr; double Clock = 0; float Tick = 1 / 60.f, Rest = 0; bool Closing = false, AutoSpawn = true, Headless = false; float Respawn = 4; // AutoSpawn - создавать персонажей при входе и через Respawn секунд после гибели
    Ref<Instance> Root; Instance *Space, *Storage, *Hidden, *ServerScripts, *StarterGui, *Players, *Run, *Input, *Tweens, *Starter; Sky* Light; Landscape* Land; CameraView* View; Player* Me = nullptr; // Space - Workspace, Me - местный игрок
    std::vector<Part*> ByBody; std::vector<Decal*> Decals; std::vector<LightSource*> Lights; std::vector<Humanoid*> Walkers; std::vector<Ref<Instance>> Fresh, Moves, Edited, Playing; uint32_t GuiVersion = 1, SkinVersion = 1; // Fresh - скрипты, ждущие запуска, Moves и Edited - что изменилось для сети
    std::function<void(Instance& Event, const Values&)> ToServer; std::function<void(Instance& Event, Player* To, const Values&)> ToClient; std::function<void(Part&, Player*)> Give; // Подключает сеть: события и передача частей под управление игрока
    std::function<void(const std::string&, int Level)> Print; // Level: 0 - обычное, 1 - предупреждение, 2 - ошибка

    explicit Game(Role Mode = Role::Offline); ~Game() { Closing = true; Fresh.clear(), Moves.clear(), Edited.clear(), Playing.clear(); if (Root) Root->ClearChildren(); }
    Ref<Instance> Create(std::string_view ClassName, Instance* Parent = nullptr) { auto* C = FindClass(ClassName); if (!C) return {}; Ref<Instance> I = C->Make(*C); I->Host = this; if (Parent) I->SetParent(Parent); return I; }
    template <class T = Part> T* Make(std::string_view ClassName, Instance* Parent) { return static_cast<T*>(Create(ClassName, Parent).Get()); } // Родитель обязателен: он держит объект живым
    Instance* Service(std::string_view Name) const { for (auto& C : Root->Children()) if (C->Class.Name == Name || C->Name == Name) return C.Get(); return nullptr; }

    void SetHeadless(bool On) { // Без картинки мир считается так же, но всё, что нужно только глазам, не готовится и не хранится
        if (On == Headless) return;
        Headless = On; if (On) Assets.Strip(), Physics.Watched = false, Physics.Altered = {}, Ground.Unload(); else Assets.Restore();
        ++GuiVersion, ++SkinVersion;
    }
    void Simulate(float Elapsed); // Физика фиксированными шагами, персонажи, касания, плавные переходы
    bool RayCast(Vec3 From, Vec3 Way, RayHit& Out, const RayFilter& F = {}) const;
    template <class Fn> void PartsIn(Vec3 Low, Vec3 High, Fn&& Do) { Physics.Overlap(Low, High, [&](int I) { if (Part* P = Of(I)) Do(*P); }); }
    void Explode(Vec3 At, float Radius, float Force, bool Dig = true); // Взрыв: яма в рельефе и толчок всем рядом
    Part* Of(int Body) const { return Body >= 0 && Body < (int)ByBody.size() ? ByBody[Body] : nullptr; }
    static Frame Pivot(Instance& I); static std::pair<Vec3, Vec3> Bounds(Instance& I); void PivotTo(Instance& I, const Frame& F);
    void MoveMany(const std::vector<std::pair<Part*, Frame>>& All); // Переставить сразу много частей: каждую сборку - один раз
    Player* Join(double UserId, const std::string& Name, int Peer = -1); void Quit(Player& P); Instance* Spawn(Player& P); // Игрок вошёл, вышел, получил нового персонажа
    void ShowGui(Player& P) { auto Copy = [&](const char* N, Instance* From) { if (auto* G = P.Find(N)) { for (auto& C : std::vector<Ref<Instance>>(From->Children())) C->Clone()->SetParent(G); } }; Copy("PlayerGui", StarterGui), Copy("PlayerScripts", Starter); } // Копия StarterGui и StarterPlayer для игрока
    Tween* Animate(Instance& Target, float Length, const std::vector<std::pair<std::string, Value>>& Goals, Easing Style = Easing::Quad, EaseWay Way = EaseWay::Out);
    std::vector<uint8_t> Save(Instance* From = nullptr) const; bool Load(const uint8_t* Data, size_t Size, Instance* To = nullptr); // Карта вместе с рельефом
    void Log(const std::string& S, int Level = 0) const { if (Print) Print(S, Level); else std::fprintf(Level ? stderr : stdout, "%s\n", S.c_str()); }
    void Mark(Instance& I, int Index) { if (Mode == Role::Server && I.Id && !(I.Class.All[Index]->Flags & Property::Local)) { if (!I.Dirty) Edited.push_back(&I); I.Dirty |= 1ull << Index; } }
    void Moved(Part& P); // Закреплённую часть переставили: клиенты должны узнать. О незакреплённых сообщает физика
    void FireServer(Instance& E, const Values& V) { if (ToServer) return ToServer(E, V); Values A{Ref<Instance>(Me)}; A.insert(A.end(), V.begin(), V.end()); E.Fire("OnServerEvent", A); } // Без сети события ходят внутри игры
    void FireClient(Instance& E, Player* To, const Values& V) { if (ToClient) ToClient(E, To, V); else E.Fire("OnClientEvent", V); } // To = nullptr - всем
    void SetOwner(Part& P, Player* To) { if (Give) Give(P, To); else P.Keeper = To; } // Кто считает физику части: игрок или сервер (nullptr)
    void Wire(Script& S) { if (!Closing) Fresh.push_back(&S); }
};

// ---------- Дерево ----------
inline void Instance::Changed(int I) {
    if (Host) Host->Mark(*this, I);
    if (Events.empty()) return;
    const char* N = Class.All[I]->Name; for (auto& [K, S] : Events) if (K == "Changed" || (K.size() > 8 && K.compare(0, 8, "Changed:") == 0 && K.compare(8, K.npos, N) == 0)) { Ref<Instance> Self = this; Fire("Changed", {std::string(N)}), Fire(std::string("Changed:") + N, {GetAt(I)}); return; }
}
inline void Instance::SetAttribute(const std::string& N, const Value& V) {
    auto It = std::find_if(Extra.begin(), Extra.end(), [&](auto& E) { return E.first == N; }); if (It != Extra.end() ? It->second == V : V.index() == 0) return;
    if (!V.index()) Extra.erase(It); else if (It != Extra.end()) It->second = V; else Extra.push_back({N, V});
    if (int I = IndexOf("Attributes"); I >= 0 && Host) Host->Mark(*this, I);
    Fire("AttributeChanged", {N});
}
inline bool Instance::SetParent(Instance* To) {
    if (To == Above) return true;
    if (Dead || To == this || (To && (To->Dead || To->Inside(this)))) return false;
    Ref<Instance> Self = this, Old = Above;
    if (Old) { auto& V = Old->Below; V.erase(std::find(V.begin(), V.end(), Self)); }
    Above = To; if (To) To->Below.push_back(Self);
    if (Host && !Host->Closing && Host->Mode == Role::Server) Host->Moves.push_back(this);
    Rescope(); if (Old) Old->Adopted(*this, false), Old->Fire("ChildRemoved", {Self});
    if (To && Above == To) { To->Adopted(*this, true), To->Fire("ChildAdded", {Self}); for (Instance* A = To; A; A = A->Above) if (A->Heard("DescendantAdded")) Walk([&](Instance& I) { A->Fire("DescendantAdded", {Ref<Instance>(&I)}); }); }
    Fire("AncestryChanged", {Self, Ref<Instance>(Above)}); return true;
}
inline void Instance::Rescope() {
    bool L = Above && Above->Live, W = Above && Host && (Above->World || Above == Host->Space); if (L == Live && W == World) return;
    std::swap(L, Live), std::swap(W, World), Scoped(L, W); for (size_t I = 0; I < Below.size(); ++I) { Ref<Instance> C = Below[I]; C->Rescope(); }
}
inline void Instance::Destroy() {
    if (Dead) return;
    Ref<Instance> Self = this; Fire("Destroying"), SetParent(nullptr), Dead = true, ClearChildren(); for (auto& [N, S] : Events) S->Clear();
}
inline Ref<Instance> Instance::Clone() const {
    std::unordered_map<const Instance*, Instance*> Map; auto Deep = [&](auto&& Self, const Instance& I) -> Ref<Instance> {
        Ref<Instance> N = I.Class.Make(I.Class); N->Host = I.Host, N->Copy(I); Map[&I] = N.Get(); for (size_t K = 0; K < I.Class.All.size(); ++K) if (auto* P = I.Class.All[K]; P->Set && !(P->Flags & Property::ReadOnly) && std::string_view(P->Name) != "Parent") P->Set(*N, P->Get(I));
        N->Extra = I.Extra; for (auto& C : I.Below) Self(Self, *C)->SetParent(N.Get()); return N;
    };
    Ref<Instance> Out = Deep(Deep, *this); for (auto& [Old, New] : Map) for (auto* P : New->Class.All) if (P->Type == Kind::Object && P->Set && std::string_view(P->Name) != "Parent") if (Value V = P->Get(*New); auto* R = std::get_if<Ref<Instance>>(&V)) if (auto It = Map.find(R->Get()); It != Map.end()) P->Set(*New, Ref<Instance>(It->second)); // Ссылки внутри копии ведут на копии
    return Out;
}

// ---------- Части ----------
inline const Properties& Part::Look() const { return Body >= 0 ? static_cast<const Properties&>(Host->Physics[Body]) : *Own; }
template <class Fn> void Part::Change(Fn&& Do) { if (Body >= 0) Host->Physics.Change(Body, Do); else Do(*Own); }
inline void Part::MoveTo(const Frame& F) { if (Body >= 0) Host->Physics.MoveTo(Body, F), Host->Moved(*this); else Own->Position = F.Position, Own->Rotation = F.Rotation; }
inline void Part::Settle() { bool A = Fixed, K = Remote && !Fixed; if (Look().Anchored != A || Look().Kinematic != K) Change([&](Properties& P) { P.Anchored = A, P.Kinematic = K; }); }
inline void Part::Scoped(bool, bool) {
    if (World == (Body >= 0)) return;
    if (World) { Own->Touch = Heard("Touched") || Heard("TouchEnded"); Body = Host->Physics.Add(*Own); if (Body < 0) return; Own = nullptr; if ((int)Host->ByBody.size() <= Body) Host->ByBody.resize(Body + 64); Host->ByBody[Body] = this; }
    else { Own = std::make_unique<Properties>(Host->Physics[Body]), Host->ByBody[Body] = nullptr; int B = Body; Body = -1; for (Weld* J : Joints) J->Cut(); Host->Physics.Remove(B); }
    for (size_t I = 0; I < Joints.size(); ++I) Joints[I]->Link();
}
inline void Part::Listened(std::string_view E) { if ((E == "Touched" || E == "TouchEnded") && Body >= 0) Change([](Properties& P) { P.Touch = true; }); }
inline void Weld::Link() {
    auto As = [](const Weak& R) { return R && R->IsA("BasePart") ? static_cast<Part*>(R.Get()) : nullptr; }; Part *X = As(A), *Y = As(B); bool Want = On && World && X && Y && X->Body >= 0 && Y->Body >= 0;
    if (Joined && (!Want || Ia != X->Body || Ib != Y->Body)) Cut();
    if (!Want || Joined) return;
    if (Host->Mode != Role::Client) { Frame F = X->Place().Inverse() * Y->Place(); if (!(F == Rest)) { Rest = F; if (int I = IndexOf("Rest"); I >= 0) Changed(I); } }
    else if (Told) { if (Y->Fixed || (Y->Remote && !X->Remote)) X->MoveTo(Y->Place() * Rest.Inverse()); else Y->MoveTo(X->Place() * Rest); }
    Ia = X->Body, Ib = Y->Body, Joined = true, Host->Physics.Weld(Ia, Ib);
}
inline void Weld::Cut() { if (Joined) Joined = false, Host->Physics.Unweld(Ia, Ib); }
inline Weld::~Weld() { for (Weak* R : {&A, &B}) if (*R) std::erase(static_cast<Part*>(R->Get())->Joints, this); }
inline Decal::~Decal() { if (Host) std::erase(Host->Decals, this); } inline LightSource::~LightSource() { if (Host) std::erase(Host->Lights, this); } inline Humanoid::~Humanoid() { if (Host) std::erase(Host->Walkers, this); }
template <class T> void Track(std::vector<T*>& V, T* I, bool In) { auto It = std::find(V.begin(), V.end(), I); if (In && It == V.end()) V.push_back(I); if (!In && It != V.end()) V.erase(It); }
inline void Decal::Load() { if (World) Skin = Host->Assets.PictureOf(File); ++Host->SkinVersion; }
inline void Decal::Scoped(bool, bool) { Track(Host->Decals, this, World), Load(); }
inline void LightSource::Scoped(bool, bool) { Track(Host->Lights, this, World); }
inline void Humanoid::Scoped(bool, bool) { Track(Host->Walkers, this, World); }
inline void Script::Scoped(bool Was, bool) { if (Live != Was) { if (Live) Host->Wire(*this); else if (Running && Host->Scripts) Running = false, Host->Scripts->Stop(*this); } }
inline void GuiBase::Touch() { if (Host) ++Host->GuiVersion; }

// ---------- Персонаж ----------
inline Part* Humanoid::Root() const { auto* P = Parent() ? Parent()->Find("HumanoidRootPart") : nullptr; return P && P->IsA("BasePart") ? static_cast<Part*>(P) : nullptr; }
inline void Humanoid::Hurt(float To) { float Was = Health; Health = std::clamp(To, 0.f, Most); if (Health == Was) return; Fire("HealthChanged", {(double)Health}); if (Health <= 0) Fire("Died"); }
inline void Humanoid::Drive(float Dt) {
    Part* R = Root(); if (!R || R->Body < 0 || R->Fixed || R->Remote || Health <= 0) return;
    class World& W = Host->Physics; const Frozen::Body& B = W[R->Body]; Vec3 V = B.Velocity, At = B.Position, Under; const float Half = B.Size.Y / 2, Reach = Hip + Half; float Near = Reach + 1.5f; Air = std::max(0.f, Air - Dt);
    if (Going) { Vec3 D = Goal - At; D.Y = 0; if (Length(D) < 1) Going = false, Way = {}, Fire("MoveToFinished", {true}); else Way = Normalize(D); }
    Grounded = false; for (int K = 0; K < 5; ++K) { // Земля под ногами: луч из середины и четыре по краям
        Vec3 O = At + Vec3{K == 1 ? .8f : K == 2 ? -.8f : 0, 0, K == 3 ? .4f : K == 4 ? -.4f : 0}; float D = Near; Vec3 N; Material M;
        if (int I = W.RayCast(O, {0, -1, 0}, D, [&](int I) { auto& Q = W.All()[I]; return Q.Collide && Q.Host != B.Host && (W.Filter[B.Team & 31] >> (Q.Team & 31) & 1); }); I >= 0) Near = D, Grounded = true, Under = W[I].VelocityAt(O - Vec3{0, D, 0});
        if (W.Ground.RayCast(O, {0, -1, 0}, D = Near, N, M)) Near = D, Grounded = N.Y > .5f || K, Under = {};
    }
    Vec3 Want = Vec3{Way.X, 0, Way.Z}; if (float L = Length(Want); L > 1) Want = Want / L; float Spin = 0; const bool Swim = B.Wet && !Grounded;
    if (Dot(Want, Want) > .01f) { float Now = std::atan2(B.Basis.C.X, B.Basis.C.Z), To = std::atan2(-Want.X, -Want.Z), D = To - Now; D -= std::round(D / 6.2831853f) * 6.2831853f, Spin = std::clamp(D * 12, -12.f, 12.f); }
    Want = Want * (Swim ? Speed * .7f : Speed) + Vec3{Under.X, 0, Under.Z}; Vec3 Miss{Want.X - V.X, 0, Want.Z - V.Z}; float L = Length(Miss), Most = (Grounded ? 320.f : 120.f) * Dt; V += L > Most ? Miss * (Most / L) : Miss;
    if (Leap && ((Grounded && Air <= 0) || Swim)) V.Y = Swim ? Speed * .8f : Jump + std::max(Under.Y, 0.f), Air = Swim ? 0 : .25f, Fire("Jumping", {true});
    else if (Grounded && Air <= 0) V.Y = std::clamp((Reach - Near) * 14, -40.f, 24.f) + Under.Y - W.GravityForce.Y * Dt * .5f; // Пружина держит на высоте бёдер: ступеньки и кочки проходятся сами
    if (Dot(V - B.Velocity, V - B.Velocity) > 1e-4f || std::fabs(Spin - B.Spin.Y) > .01f) W.Steer(R->Body, V, {0, Spin, 0});
}

// ---------- Игра ----------
inline Game::Game(Role Mode) : Mode(Mode) {
    Physics.GravityForce = {0, -196.2f, 0}, Physics.Unit = 3, Physics.KillHeight = Mode == Role::Client ? -1e9f : -500, Assets.Keep = false, Headless = Assets.Blind = Mode == Role::Server;
    Root = Create("DataModel"), Root->Live = true, Root->Name = "Game"; auto Add = [&](const char* N) { return Create(N, Root.Get()).Get(); };
    Space = Add("Workspace"), Players = Add("Players"), Light = (Sky*)Add("Lighting"), Storage = Add("ReplicatedStorage"), StarterGui = Add("StarterGui"), Hidden = Add("ServerStorage"), ServerScripts = Add("ServerScriptService"), Run = Add("RunService"), Input = Add("UserInputService"), Tweens = Add("TweenService"), Starter = Add("StarterPlayer");
    Land = Make<Landscape>("Terrain", Space), View = Make<CameraView>("Camera", Space);
    Physics.HullOf = [this](int M) { return M > 0 && M < (int)Assets.Models.size() ? Assets.Models[M]->Data.Shell : nullptr; };
    Assets.Loaded = [this](int M) { for (int I : std::vector<int>(Physics.Ids())) if (Part* P = Of(I); P && P->IsA("MeshPart") && Assets.ModelOf(P->MeshName) == M) P->Change([&](Properties& Q) { Q.Kind = Shape::Hull, Q.Model = M; }); ++SkinVersion; };
}
inline void Game::Simulate(float Elapsed) {
    Clock += Elapsed, Rest = std::min(Rest + Elapsed, Tick * 5);
    for (; Rest >= Tick; Rest -= Tick) {
        for (size_t I = 0; I < Walkers.size(); ++I) Walkers[I]->Drive(Tick);
        Physics.Step(Tick);
        std::vector<Touching> Events = Physics.Events; std::vector<int> Fallen = Physics.Fallen;
        for (auto& E : Events) { Ref<Instance> A = E.A < World::Reserved ? (Instance*)Land : Of(E.A), B = Of(E.B); if (!A || !B) continue; const char* N = E.Begin ? "Touched" : "TouchEnded"; A->Fire(N, {B}), B->Fire(N, {A}); }
        for (int I : Fallen) if (Ref<Instance> P = Of(I)) { Part& Q = *static_cast<Part*>(P.Get()); Q.Own = std::make_unique<Properties>(Physics.All()[I]), Q.Body = -1, ByBody[I] = nullptr; for (Weld* J : Q.Joints) J->Joined = false; Q.Destroy(); } // Упавшие за край мира
    }
    if (Mode != Role::Client && AutoSpawn) for (size_t I = 0; I < Players->Children().size(); ++I) if (Ref<Instance> K = Players->Children()[I]; K->IsA("Player")) { // Погибшие возвращаются
        auto& P = *static_cast<Player*>(K.Get()); auto* H = P.Character ? static_cast<Humanoid*>(P.Character->FindOf("Humanoid")) : nullptr; if (P.Out && (!H || H->Health <= 0 || !H->Root()) && (P.Wait += Elapsed) > Respawn) Spawn(P); }
    for (size_t I = 0; I < Playing.size();) { // Плавные переходы свойств
        Ref<Instance> Keep = Playing[I]; Tween& T = *static_cast<Tween*>(Keep.Get()); if (!T.Playing || !T.Target || T.Target->Dead) { Playing.erase(Playing.begin() + I); continue; }
        T.Time += Elapsed; float U = std::clamp((T.Time - T.Delay) / std::max(T.Length, 1e-4f), 0.f, 1.f), X = T.Turned ? 1 - U : U; bool Done = U >= 1; if (T.Time < T.Delay) { ++I; continue; }
        auto Curve = [&](float V) { const float Pi = 3.14159265f; switch (T.Style) { case Easing::Linear: return V; case Easing::Sine: return 1 - std::cos(V * Pi / 2); case Easing::Quad: return V * V; case Easing::Cubic: return V * V * V; case Easing::Quart: return V * V * V * V; case Easing::Quint: return V * V * V * V * V; case Easing::Back: return V * V * (2.70158f * V - 1.70158f); case Easing::Exponential: return V <= 0 ? 0.f : std::pow(2.f, 10 * V - 10); case Easing::Circular: return 1 - std::sqrt(std::max(0.f, 1 - V * V)); case Easing::Elastic: return V <= 0 || V >= 1 ? V : -std::pow(2.f, 10 * V - 10) * std::sin((V * 10 - 10.75f) * 2 * Pi / 3); default: { float W = 1 - V, N = 7.5625f, D = 2.75f, R = W < 1 / D ? N * W * W : W < 2 / D ? N * (W - 1.5f / D) * (W - 1.5f / D) + .75f : W < 2.5f / D ? N * (W - 2.25f / D) * (W - 2.25f / D) + .9375f : N * (W - 2.625f / D) * (W - 2.625f / D) + .984375f; return 1 - R; } } };
        float K = T.Way == EaseWay::In ? Curve(X) : T.Way == EaseWay::Out ? 1 - Curve(1 - X) : X < .5f ? Curve(X * 2) / 2 : 1 - Curve(2 - X * 2) / 2;
        auto Mix = [K](auto A, auto B) { return A + (B - A) * K; };
        for (auto& R : T.Tracks) { Value V = R.To; std::visit([&](auto& A) { using Q = std::decay_t<decltype(A)>; if (auto* B = std::get_if<Q>(&R.To)) { if constexpr (std::is_same_v<Q, double>) V = A + (*B - A) * K; else if constexpr (std::is_same_v<Q, Vec3> || std::is_same_v<Q, Vec2>) V = Mix(A, *B); else if constexpr (std::is_same_v<Q, Color>) V = Color(Mix(Vec3(A), Vec3(*B))); else if constexpr (std::is_same_v<Q, Frame>) V = Frame{Mix(A.Position, B->Position), Quat::Blend(A.Rotation, B->Rotation, K)}; else if constexpr (std::is_same_v<Q, Dim>) V = Dim{Mix(A.Scale, B->Scale), Mix(A.Offset, B->Offset)}; else if constexpr (std::is_same_v<Q, Dim2>) V = Dim2{{Mix(A.X.Scale, B->X.Scale), Mix(A.X.Offset, B->X.Offset)}, {Mix(A.Y.Scale, B->Y.Scale), Mix(A.Y.Offset, B->Y.Offset)}}; } }, R.From); T.Target->SetAt(R.Index, V); }
        if (Done) { if (T.Back && !T.Turned) T.Turned = true, T.Time = T.Delay; else if (T.Repeat) T.Repeat -= T.Repeat > 0, T.Turned = false, T.Time = 0; else { T.Playing = false; T.Fire("Completed"); continue; } }
        ++I;
    }
}
inline Tween* Game::Animate(Instance& Target, float Length, const std::vector<std::pair<std::string, Value>>& Goals, Easing Style, EaseWay Way) {
    Tween* T = Make<Tween>("Tween", Tweens); T->Target = &Target, T->Length = Length, T->Style = Style, T->Way = Way; for (auto& [N, V] : Goals) if (int I = Target.IndexOf(N); I >= 0) T->Tracks.push_back({I, {}, V}); return T;
}
inline void Play(Tween& T) { if (!T.Target) return; for (auto& R : T.Tracks) R.From = T.Target->GetAt(R.Index); T.Time = 0, T.Turned = false; if (!T.Playing) T.Playing = true, T.Host->Playing.push_back(&T); }
inline bool Game::RayCast(Vec3 From, Vec3 Way, RayHit& Out, const RayFilter& F) const {
    float Far = Length(Way); if (Far < 1e-6f) return false; Vec3 D = Way / Far; auto Listed = [&](const Instance* I) { for (auto* A : F.List) if (I == A || I->Inside(A)) return true; return false; };
    int Hit = Physics.RayCast(From, D, Far, [&](int I) { Part* P = Of(I); return P && (!F.Solid || Physics.All()[I].Collide) && (F.List.empty() || Listed(P) == F.Include); }); Out = {};
    if (Hit >= 0) Out.What = Of(Hit), Out.Normal = Physics.NormalAt(Hit, From + D * Far), Out.Kind = Material(Physics.All()[Hit].Material);
    Vec3 N; Material M; if ((F.List.empty() || Listed(Land) == F.Include) && Physics.Ground.RayCast(From, D, Far, N, M, F.Water)) Out.What = Land, Out.Normal = N, Out.Kind = M;
    Out.Distance = Far, Out.Position = From + D * Far; return Out.What;
}
inline void Game::Explode(Vec3 At, float Radius, float Force, bool Dig) {
    Vec3 R{Radius, Radius, Radius}; if (Dig) Physics.Ground.Fill(Shape::Sphere, {At, {}}, R * 2, Material::Air); Physics.Disturb(At - R, At + R);
    std::vector<int> Hit; Physics.Overlap(At - R * 1.5f, At + R * 1.5f, [&](int I) { auto& B = Physics.All()[I]; if (B.Host == I && !B.Fixed && !B.Kinematic) Hit.push_back(I); }); for (int I : Hit) { auto& B = Physics[I]; Vec3 D = B.Center() - At; float L = std::max(Length(D), .5f); if (L < Radius * 1.5f + B.Radius) Physics.SetVelocity(I, B.Velocity + (D / L + Vec3{0, .4f, 0}) * (Force * std::max(0.f, 1 - L / (Radius * 2 + B.Radius))), B.Spin + Vec3{D.Z, 0, -D.X} / L); }
}
inline std::pair<Vec3, Vec3> Game::Bounds(Instance& I) { Vec3 Low{1e30f, 1e30f, 1e30f}, High = -Low; I.Walk([&](Instance& C) { if (C.IsA("BasePart")) { auto& L = static_cast<Part&>(C).Look(); Mat3 M = L.Rotation.ToMatrix(); Vec3 H = L.Size / 2, E{std::fabs(M.A.X) * H.X + std::fabs(M.B.X) * H.Y + std::fabs(M.C.X) * H.Z, std::fabs(M.A.Y) * H.X + std::fabs(M.B.Y) * H.Y + std::fabs(M.C.Y) * H.Z, std::fabs(M.A.Z) * H.X + std::fabs(M.B.Z) * H.Y + std::fabs(M.C.Z) * H.Z}; Low = Min(Low, L.Position - E), High = Max(High, L.Position + E); } }); if (Low.X > High.X) Low = High = {}; return {Low, High}; }
inline Frame Game::Pivot(Instance& I) { if (I.IsA("BasePart")) return static_cast<Part&>(I).Place(); if (I.IsA("Model")) if (auto& P = static_cast<Model&>(I).Primary; P && P->IsA("BasePart")) return static_cast<Part*>(P.Get())->Place(); auto [A, B] = Bounds(I); return {(A + B) / 2, {}}; }
inline void Game::PivotTo(Instance& I, const Frame& F) { Frame D = F * Pivot(I).Inverse(); std::vector<std::pair<Part*, Frame>> All; I.Walk([&](Instance& C) { if (C.IsA("BasePart")) { auto& P = static_cast<Part&>(C); All.push_back({&P, D * P.Place()}); } }); MoveMany(All); }
inline void Game::MoveMany(const std::vector<std::pair<Part*, Frame>>& All) {
    std::unordered_map<int, char> Done; Physics.Regroup();
    for (auto& [P, F] : All) { if (P->Body < 0) { P->MoveTo(F); continue; } if (!Done.empty() && Done.count(P->Body)) continue; if (!P->Joints.empty()) for (int M : Physics.Mates(P->Body)) Done[M] = 1; P->MoveTo(F); }
}
inline void Game::Moved(Part& P) { if (Mode != Role::Server || !P.Fixed) return; const int K = P.IndexOf("CFrame"); if (P.Joints.empty()) { Mark(P, K); return; } for (int M : Physics.Mates(P.Body)) if (Part* Q = Of(M)) Mark(*Q, K); }
inline Player* Game::Join(double UserId, const std::string& Name, int Peer) {
    Ref<Instance> Keep = Create("Player"); Player* P = static_cast<Player*>(Keep.Get()); P->Name = Name.empty() ? "Player" : Name.substr(0, 64), P->UserId = UserId, P->Peer = Peer; Create("PlayerGui", P), Create("Backpack", P), Create("PlayerScripts", P); P->SetParent(Players); if (Mode != Role::Server && !Me) Me = P;
    Players->Fire("PlayerAdded", {Keep}); if (P == Me) ShowGui(*P); return P;
}
inline void Game::Quit(Player& P) { Ref<Instance> Keep = &P; Players->Fire("PlayerRemoving", {Keep}); if (Ref<Instance> C = P.Character) C->Destroy(); if (&P == Me) Me = nullptr; P.Destroy(); }
inline Instance* Game::Spawn(Player& P) { // Простой персонаж из шести частей. Свой можно положить в StarterGui -> ReplicatedStorage под именем StarterCharacter
    if (P.Character) { Ref<Instance> Old = P.Character; P.Fire("CharacterRemoving", {Old}); Old->Destroy(); }
    Vec3 At{0, 20, 0}; std::vector<Part*> Pads; Space->Walk([&](Instance& I) { if (I.Class.Is("SpawnLocation")) Pads.push_back(static_cast<Part*>(&I)); }); if (!Pads.empty()) { auto& L = Pads[size_t(P.UserId < 0 ? -P.UserId : P.UserId) % Pads.size()]->Look(); At = L.Position + Vec3{0, L.Size.Y / 2 + 4, 0}; }
    Ref<Instance> C; if (auto* Own = Storage->Find("StarterCharacter")) C = Own->Clone();
    else {
        C = Create("Model"); auto Add = [&](const char* N, Vec3 Size, Vec3 Off, Color Tint, bool Solid) { Part* B = Make<Part>("Part", C.Get()); B->Name = N, B->Change([&](Properties& Q) { Q.Size = Size, Q.Position = Off, Q.Color = Tint, Q.Collide = Solid, Q.Upright = true, Q.Material = (int)Material::SmoothPlastic, Q.Slipperiness = 1, Q.Density = Solid ? .7f : .1f; }); return B; };
        Part* R = Add("HumanoidRootPart", {2, 2, 1}, {}, {.2f, .45f, .75f}, true); static_cast<Model*>(C.Get())->Primary = R; Color Skin(.95f, .8f, .45f), Leg(.35f, .55f, .3f);
        for (Part* B : {Add("Head", {1.2f, 1.2f, 1.2f}, {0, 1.6f, 0}, Skin, true), Add("Left Arm", {1, 2, 1}, {-1.5f, 0, 0}, Skin, false), Add("Right Arm", {1, 2, 1}, {1.5f, 0, 0}, Skin, false), Add("Left Leg", {1, 2, 1}, {-.5f, -2, 0}, Leg, false), Add("Right Leg", {1, 2, 1}, {.5f, -2, 0}, Leg, false)}) { Weld* W = Make<Weld>("WeldConstraint", R); W->Set("Part0", Ref<Instance>(R)), W->Set("Part1", Ref<Instance>(B)); }
        Create("Humanoid", C.Get());
    }
    C->Name = P.Name; C->Walk([&](Instance& I) { if (I.IsA("BasePart")) { auto& Q = static_cast<Part&>(I); Q.Keeper = &P, Q.Remote = Mode == Role::Server && P.Peer >= 0, Q.Settle(); } }); PivotTo(*C, {At, {}}); C->SetParent(Space), P.Character = C; if (int I = P.IndexOf("Character"); I >= 0) P.Changed(I);
    P.Out = true, P.Wait = 0, P.Fire("CharacterAdded", {C}); if (&P == Me) View->Subject = C->FindOf("Humanoid"); return C.Get();
}

} // namespace Frozen
#include "Classes.hpp"
