#pragma once
#include "Game.hpp"
#include <deque>
#include <map>
#include <set>
#include <unordered_set>

namespace Frozen {

class Pipe { // Надёжный поток байтов поверх пакетов, которые теряются, повторяются и обгоняют друг друга, плюс быстрые данные без повтора
public:
    static constexpr size_t Mtu = 1180, Window = 1 << 20; float Lag = .1f; size_t Sent = 0, Lost = 0; // Lag - время пути туда и обратно, Sent - всего байт отправлено
    void Say(const uint8_t* D, size_t N) { Out.insert(Out.end(), D, D + N); }
    size_t Unsent() const { return Out.size() - size_t(Edge - Base); }
    // Собрать пакет: подтверждения, куски потока и быстрые данные Quick. false - отправлять нечего
    bool Pack(double Now, std::vector<uint8_t>& P, const std::vector<uint8_t>* Quick, bool Force) {
        Writer W; W.Raw(++Seq), W.Raw(Top), W.Raw(Got); size_t Room = Mtu - 12 - (Quick ? Quick->size() + 3 : 0); bool Any = Quick || Force; std::vector<uint64_t> Held; const float Wait = std::max(.08f, Lag * 1.6f);
        for (auto& S : Parts) { if (Room < 16) break; if (Now - S.Time < Wait * float(1 << std::min(S.Tries, 4)) || S.Size + 12 > Room) continue; ++S.Tries, ++Lost, Rate = std::max<size_t>(Rate * 9 / 10, 32768), S.Time = Now, Put(W, S.From, S.Size), Room -= S.Size + 12, Held.push_back(S.From), Any = true; } // Потерянное - заново
        while (Unsent() && Room > 40 && Edge - Base < Rate) { size_t N = std::min({Unsent(), Room - 12, size_t(1000)}); Parts.push_back({Edge, (uint32_t)N, Now, 0}), Put(W, Edge, N), Held.push_back(Edge), Edge += N, Room -= N + 12, Any = true; }
        if (!Any) { --Seq; return false; } if (Quick) W.Byte(2), W.Raw((uint16_t)Quick->size()), W.Bytes(Quick->data(), Quick->size());
        Trips.push_back({Seq, Now, std::move(Held)}); if (Trips.size() > 600) Trips.pop_front(); P = std::move(W.Data), Sent += P.size(), Fresh = false; return true;
    }
    template <class Fn> bool Open(double Now, const uint8_t* D, size_t N, Fn&& Quick) { // Разобрать пакет. Quick(чтение) - для быстрых данных. false - пакет испорчен
        Reader R(D, N); uint16_t S = R.Raw<uint16_t>(), A = R.Raw<uint16_t>(); uint32_t B = R.Raw<uint32_t>(); if (R.Bad) return false; int16_t Step = int16_t(S - Top); const bool Newer = Step > 0 || !Begun;
        if (Newer) Got = Begun ? (Step < 32 ? Got << Step | (Step <= 32 ? 1u << (Step - 1) : 0) : 0) : 0, Top = S, Begun = true; else { if (!Step || Step < -32 || Got >> (-Step - 1) & 1) return true; Got |= 1u << (-Step - 1); } Fresh = true;
        for (auto It = Trips.begin(); It != Trips.end();) { int16_t K = int16_t(A - It->Seq); if (K < 0 || K > 32 || (K && !(B >> (K - 1) & 1))) { It = K > 200 ? Trips.erase(It) : std::next(It); continue; } if (!K) Lag += ((float)(Now - It->Time) - Lag) * .1f; for (uint64_t F : It->Held) Confirm(F); Acked.push_back(It->Seq), It = Trips.erase(It); }
        while (R.P < R.End && !R.Bad) { int T = R.Byte(); if (T == 1) { uint64_t F = R.Var(); size_t L = R.Raw<uint16_t>(); if (L > R.Left()) return false; Take(F, R.P, L), R.P += L; } else if (T == 2) { size_t L = R.Raw<uint16_t>(); if (L > R.Left()) return false; Reader Q(R.P, L); Quick(Q, Newer), R.P += L; } else return false; }
        return !R.Bad;
    }
    std::vector<uint8_t> In; std::vector<uint16_t> Acked; uint16_t Seq = 0; bool Fresh = false; // In - принятая часть потока, Acked - номера пакетов, о доставке которых мы узнали, Fresh - пора подтвердить полученное
private:
    struct Part1 { uint64_t From; uint32_t Size; double Time; int Tries; }; struct Trip { uint16_t Seq; double Time; std::vector<uint64_t> Held; };
    std::deque<uint8_t> Out; std::vector<Part1> Parts; std::deque<Trip> Trips; std::map<uint64_t, std::vector<uint8_t>> Late; uint64_t Base = 0, Edge = 0, Next = 0; uint16_t Top = 0; uint32_t Got = 0; bool Begun = false; size_t Rate = 65536, Stored = 0; // Out - байты потока от Base, Edge - докуда отправлено, Rate - сколько можно держать в пути
    void Put(Writer& W, uint64_t From, size_t N) { W.Byte(1), W.Var(From), W.Raw((uint16_t)N); auto B = Out.begin() + (ptrdiff_t)(From - Base); W.Data.insert(W.Data.end(), B, B + (ptrdiff_t)N); }
    void Confirm(uint64_t F) { auto It = std::find_if(Parts.begin(), Parts.end(), [&](auto& S) { return S.From == F; }); if (It == Parts.end()) return; Rate = std::min(Rate + It->Size, Window / 2), Parts.erase(It); uint64_t Low = Edge; for (auto& S : Parts) Low = std::min(Low, S.From); Out.erase(Out.begin(), Out.begin() + (ptrdiff_t)(Low - Base)), Base = Low; }
    void Take(uint64_t F, const uint8_t* D, size_t N) {
        if (F + N <= Next || F > Next + Window) return; if (F > Next) { if (Stored < Window && !Late.count(F)) Late.emplace(F, std::vector<uint8_t>(D, D + N)), Stored += N; return; }
        size_t Skip = size_t(Next - F); In.insert(In.end(), D + Skip, D + N), Next = F + N;
        while (!Late.empty() && Late.begin()->first <= Next) { auto& [G, V] = *Late.begin(); if (G + V.size() > Next) In.insert(In.end(), V.begin() + ptrdiff_t(Next - G), V.end()), Next = G + V.size(); Stored -= V.size(), Late.erase(Late.begin()); }
    }
};

struct Motion { Vec3 P; Quat Q; Vec3 V, W; bool Falls = false; Vec3 At(float T, Vec3 G) const { return P + V * T + (Falls ? G * (T * T * .5f) : Vec3{}); } Quat Turned(float T) const { return Q.Turn(W * T); } }; // Состояние тела: по нему обе стороны одинаково предсказывают движение

// Репликация мира. Главный - сервер: он рассылает объекты, изменения свойств, рельеф и движение. Правки, сделанные на клиенте местными скриптами, остаются у клиента
class Network {
public:
    Game& G; float Rate = 30; size_t Budget = 60000; float Reach = 1e9f; // Rate - снимков движения в секунду, Budget - байт в секунду на игрока для движения
    std::function<void(int Peer, const uint8_t*, size_t)> Send; // Отправить пакет: любым способом, терять и путать порядок можно. У клиента Peer = 0
    std::function<bool(int Peer, const std::string& Name, double UserId, const std::string& Pass)> Accept; // Пускать ли игрока
    std::function<bool(Player&, Part&, const Frame&)> Allow; // Верить ли положению, которое прислал игрок. По умолчанию - ограничение скорости
    std::function<void(bool Joined, const std::string& Why)> Joined; // У клиента: вошли или отказано
    float MaxSpeed = 300; bool Ready = false; struct { size_t Out = 0, In = 0; int Objects = 0, Moving = 0, Skipped = 0; } Stats; // Skipped - сколько движений не пришлось слать: клиент угадывает их сам

    explicit Network(Game& G) : G(G) {
        ById.resize(64); uint32_t N = 0; for (auto& C : G.Root->Children()) Bind(*C, ++N); Bind(*G.Land, 50); Free = 64;
        if (G.Mode == Role::Server) { G.ToClient = [this](Instance& E, Player* To, const Values& V) { Writer W; W.Byte(Event), W.Var(E.Id), Pack(W, V); for (auto& [I, P] : Peers) if (P->Who && (!To || P->Who.Get() == To) && Knows(*P, E.Id)) Say(*P, W); }; G.Give = [this](Part& P, Player* To) { Grant(P, To); }; }
        else { G.ToServer = [this](Instance& E, const Values& V) { Writer W; W.Byte(Event), W.Var(E.Id), Pack(W, V); if (E.Id && !Peers.empty()) Say(*Peers.begin()->second, W); }; }
    }
    // ---------- Для приложения ----------
    void Connect(const std::string& Name, double UserId, const std::string& Pass = "") { Peers.clear(), Peers[0] = std::make_unique<Peer>(); Writer W; W.Byte(Hello), W.Raw(Mark()), W.Text(Name), W.Raw(UserId), W.Text(Pass), Say(*Peers[0], W); } // Клиент: попроситься на сервер
    void Leave(int Id) { auto It = Peers.find(Id); if (It == Peers.end()) return; auto P = std::move(It->second); Peers.erase(It); if (P->Who) G.Quit(*static_cast<Player*>(P->Who.Get())); } // Связь с игроком пропала
    void Receive(int Id, const uint8_t* D, size_t N) { // Пришёл пакет
        Stats.In += N; auto It = Peers.find(Id); if (It == Peers.end()) { if (G.Mode != Role::Server || Peers.size() >= 256) return; It = Peers.emplace(Id, std::make_unique<Peer>()).first; }
        Peer& P = *It->second; P.Heard = Clock; if (!P.Line.Open(Clock, D, N, [&](Reader& R, bool Newer) { if (Newer) Moves(P, R); })) return;
        for (uint16_t S : P.Line.Acked) for (auto M = P.Flights.begin(); M != P.Flights.end();) if (M->Seq == S) { for (auto [K, Turn] : M->What) if (auto Q = P.Told.find(K); Q != P.Told.end() && Q->second.Turn == Turn) Q->second.Sure = true; M = P.Flights.erase(M); } else ++M; P.Line.Acked.clear();
        auto& In = P.Line.In; size_t At = 0; for (;;) { Reader R(In.data() + At, In.size() - At); size_t L = R.Var(); if (R.Bad || L > R.Left()) { if (!R.Bad && L > (1u << 22)) return Leave(Id); break; } Reader M(R.P, L); Handle(Id, P, M), At = size_t(R.P - In.data()) + L; if (Peers.find(Id) == Peers.end()) return; } In.erase(In.begin(), In.begin() + (ptrdiff_t)At);
    }
    void Step(float Dt) { // Раз в кадр, после Simulate
        Clock += Dt; Follow(Dt); Since += Dt; if (Since < 1 / Rate) return; Since = std::fmod(Since, 1 / Rate); ++Turn; if (G.Mode == Role::Server) Gather();
        std::vector<int> Quiet; for (auto& [I, P] : Peers) { if (G.Mode == Role::Server) { if (Clock - P->Heard > 15) { Quiet.push_back(I); continue; } if (P->Who) Feed(*P); } Flush(I, *P); } for (int I : Quiet) Leave(I);
        if (G.Mode == Role::Server) for (auto& [Id, M] : Movers) M.Was = M.Now, M.Now = false;
    }
    int PeerOf(const Player& P) const { for (auto& [I, Q] : Peers) if (Q->Who == &P) return I; return -1; }
    float Lag(int Peer = 0) const { auto It = Peers.find(Peer); return It == Peers.end() ? 0 : It->second->Line.Lag; }
    size_t Bytes() const { size_t S = ById.capacity() * 8 + Movers.size() * 96; for (auto& [I, P] : Peers) S += P->Known.capacity() / 8 + P->Queue.size() * 8 + P->Told.size() * 112 + P->Soil.size() * 24; return S; }
    Instance* Of(uint32_t Id) const { return Id < ById.size() ? ById[Id].Get() : nullptr; }

private:
    enum Kind0 : uint8_t { Hello = 1, Welcome, Refuse, Spawned, Update, Parent, Remove, Event, Soil, Own, Done };
    struct Told0 { Motion M; uint32_t Turn = 0; double Time = 0; float Rank = 0; bool Sure = false; }; struct Flight { uint16_t Seq; std::vector<std::pair<uint32_t, uint32_t>> What; };
    struct Peer { Pipe Line; Weak Who; std::vector<bool> Known; std::deque<Ref<Instance>> Queue; std::vector<uint64_t> Land; std::unordered_set<uint64_t> Soil; std::unordered_map<uint32_t, Told0> Told; std::deque<Flight> Flights; double Heard = 0; float Events = 0; bool Whole = false; }; // Known - какие объекты клиент уже получил, Queue и Land - что ещё не отправлено, Told - что клиент знает о движении
    struct Mover { Motion M; bool Now = false, Was = false; double Seen = 0; }; struct Guide { Motion M; double Time = 0; }; // Guide - последние данные о движении чужой части
    std::map<int, std::unique_ptr<Peer>> Peers; std::vector<Weak> ById; std::vector<uint32_t> Spare; uint32_t Free = 64, Turn = 0, Ground = 0; double Clock = 0, Skew = 1e9; float Since = 0; std::unordered_map<uint32_t, Mover> Movers; std::unordered_map<uint32_t, Guide> Guides;

    static uint32_t Mark() { uint32_t H = 2166136261u; for (auto& C : Classes()) { for (const char* S = C.Name; *S; ++S) H = (H ^ (uint8_t)*S) * 16777619u; for (auto* P : C.All) for (const char* S = P->Name; *S; ++S) H = (H ^ (uint8_t)*S) * 16777619u; } return H; } // Отпечаток таблицы классов: версии игры должны совпадать
    static bool Knows(const Peer& P, uint32_t Id) { return Id && Id < P.Known.size() && P.Known[Id]; }
    static void Say(Peer& P, const Writer& W) { Writer L; L.Var(W.Data.size()), P.Line.Say(L.Data.data(), L.Data.size()), P.Line.Say(W.Data.data(), W.Data.size()); }
    void Pack(Writer& W, const Values& V) { W.Var(V.size()); for (auto& X : V) Write(W, X, [](const Instance* I) { return I ? I->Id : 0u; }); }
    bool Unpack(Reader& R, Values& V) { size_t N = R.Var(); if (N > 64) return false; for (size_t I = 0; I < N && !R.Bad; ++I) V.push_back(Read(R, [&](uint64_t K) { return Of((uint32_t)K); })); return !R.Bad; }
    void Bind(Instance& I, uint32_t Id) { I.Id = Id; if (Id >= ById.size()) ById.resize(Id + Id / 2 + 64); ById[Id] = &I; }
    bool Shared(const Instance& I) const { if (I.Dead || !I.Live) return false; for (const Instance* A = &I; A; A = A->Parent()) { if (A == G.Hidden || A == G.ServerScripts || A == G.Tweens || A == G.View) return false; if (A->IsA("Player") && A != &I) return false; } return true; } // Содержимое игрока (PlayerGui) у каждого своё
    static bool Sends(const Instance& I, int K) { const Property& P = *I.Class.All[K]; return P.Set && !(P.Flags & (Property::ReadOnly | Property::Local)) && !(std::string_view(P.Name) == "Source" && I.Class.Name == std::string_view("Script")); } // Исходники серверных скриптов клиентам не показываем
    std::unordered_map<const ClassInfo*, Ref<Instance>> Samples; const Instance& Plain(const ClassInfo& C) { auto& I = Samples[&C]; if (!I) I = C.Make(C), I->Host = &G; return *I; } // Образец с обычными значениями: отправляем только отличия от него

    // ---------- Сервер ----------
    void Gather() { // Что изменилось с прошлого раза
        std::vector<Ref<Instance>> M; M.swap(G.Moves); std::unordered_set<Instance*> Seen;
        for (auto& R : M) { Instance& I = *R; if (!Seen.insert(&I).second || (I.Id && I.Id < 64)) continue; bool S = Shared(I);
            if (S && !I.Id) I.Walk([&](Instance& C) { if (C.Id || !Shared(C)) return; uint32_t Id; if (Spare.empty()) Id = Free++; else Id = Spare.back(), Spare.pop_back(); Bind(C, Id); for (auto& [K, P] : Peers) if (P->Who) P->Queue.push_front(&C); }); // Новое - вперёд очереди: игрок ждёт именно его
            else if (!S && I.Id) { Writer W; W.Byte(Remove), W.Var(I.Id); for (auto& [K, P] : Peers) if (Knows(*P, I.Id)) Say(*P, W); Forget(I); }
            else if (S) { Writer W; W.Byte(Parent), W.Var(I.Id), W.Var(I.Parent()->Id); for (auto& [K, P] : Peers) if (Knows(*P, I.Id)) { if (!Knows(*P, I.Parent()->Id)) Tell(*P, *I.Parent()); Say(*P, W); } }
        }
        std::vector<Ref<Instance>> E; E.swap(G.Edited); for (auto& R : E) { Instance& I = *R; uint64_t D = I.Dirty; I.Dirty = 0; if (!I.Id) continue; Writer W; W.Byte(Update), W.Var(I.Id); int N = 0; bool Moved = false; for (int K = 0; K < (int)I.Class.All.size(); ++K) if (D >> K & 1 && Sends(I, K)) { if (I.Class.All[K]->Flags & Property::Motion) { Moved = true; continue; } W.Byte(K + 1), Write(W, I.GetAt(K), [](const Instance* X) { return X ? X->Id : 0u; }), ++N; } W.Byte(0); if (N) for (auto& [K, P] : Peers) if (Knows(*P, I.Id)) Say(*P, W); if (Moved && I.IsA("BasePart")) Note(static_cast<Part&>(I)); }
        for (int B : G.Physics.Moving()) if (Part* P = G.Of(B); P && P->Id) Note(*P);
        for (auto It = Movers.begin(); It != Movers.end();) { auto& [Id, S] = *It; Instance* I = Of(Id); if (!I || !I->IsA("BasePart")) { It = Movers.erase(It); continue; } if (!S.Now && !S.Was) { Writer W; W.Byte(Update), W.Var(Id); int K = I->IndexOf("CFrame"); W.Byte(K + 1), Write(W, I->GetAt(K), [](const Instance*) { return 0u; }), W.Byte(0); auto* Kp = static_cast<Part*>(I)->Keeper.Get(); for (auto& [N, P] : Peers) { P->Told.erase(Id); if (Knows(*P, Id) && P->Who.Get() != Kp) Say(*P, W); } It = Movers.erase(It); } else ++It; } // Остановилось - точное место надёжным каналом
        Stats.Moving = (int)Movers.size(); auto& T = G.Physics.Ground; if (Ground != T.Version) { bool All = Ground < T.Forgot; auto Each = [&](uint64_t K) { for (auto& [N, P] : Peers) if (P->Who && (P->Soil.erase(K) || std::find(P->Land.begin(), P->Land.end(), K) == P->Land.end())) P->Land.push_back(K); }; if (All) for (auto& [K, C] : T.All()) Each(K); else for (auto It = std::upper_bound(T.Log.begin(), T.Log.end(), Ground, [](uint32_t V, auto& C) { return V < C.Version; }); It != T.Log.end(); ++It) Each(It->Key); Ground = T.Version; }
    }
    void Note(Part& P) { if (P.Body < 0) return; auto& B = G.Physics[P.Body]; auto& S = Movers[P.Id]; auto& H = G.Physics.All()[B.Host]; if (B.Fixed) { // Закреплённую часть двигает скрипт: скорость узнаём по прошлому месту, иначе клиенту нечего предсказывать
            Motion M{B.Position, B.Rotation, {}, {}, false}; if (const float T = float(Clock - S.Seen); S.Was && T > 1e-3f && T < .3f) { Vec3 V = (M.P - S.M.P) / T; Quat E = M.Q * S.M.Q.Conjugate(); if (E.W < 0) E = {-E.X, -E.Y, -E.Z, -E.W}; if (Length(V) < 600 && E.W > .5f) M.V = V, M.W = Vec3{E.X, E.Y, E.Z} * (2 / T); } // Быстрее - это уже телепорт
            S.M = M, S.Seen = Clock, S.Now = true; return;
        }
        S.M = {B.Position, B.Rotation, B.Fixed ? Vec3{} : B.Velocity, B.Fixed ? Vec3{} : B.Spin, H.InvMass > 0 && B.Gravity && !H.Wet && G.Physics.Airborne(P.Body)}, S.Now = true; }
    void Forget(Instance& I) { I.Walk([&](Instance& C) { if (!C.Id) return; for (auto& [K, P] : Peers) { if (C.Id < P->Known.size()) P->Known[C.Id] = false; P->Told.erase(C.Id); } ById[C.Id] = nullptr, Movers.erase(C.Id), Spare.push_back(C.Id), C.Id = 0, C.Dirty = 0; }); }
    void Tell(Peer& P, Instance& I) { // Отправить объект целиком, родителей - раньше
        if (Knows(P, I.Id) || !I.Id) return; if (Instance* A = I.Parent(); A && A != G.Root.Get()) Tell(P, *A);
        if (P.Known.size() <= I.Id) P.Known.resize(ById.size()); P.Known[I.Id] = true; Writer W; W.Byte(Spawned), W.Var(I.Id), W.Var(I.Class.Id), W.Var(I.Parent() ? I.Parent()->Id : 0); const Instance& D = Plain(I.Class); for (int K = 0; K < (int)I.Class.All.size(); ++K) if (Sends(I, K)) { Value V = I.GetAt(K); if (V != D.GetAt(K)) W.Byte(K + 1), Write(W, V, [](const Instance* X) { return X ? X->Id : 0u; }); } W.Byte(0); if (I.IsA("BasePart") && static_cast<Part&>(I).Keeper && static_cast<Part&>(I).Keeper.Get() == P.Who.Get()) W.Byte(1); else W.Byte(0); Say(P, W);
    }
    void Welcome1(int Id, Peer& P, const std::string& Name, double User) {
        Player* Who = G.Join(User, Name, Id); P.Who = Who, P.Known.assign(ById.size() + 64, false); if (G.AutoSpawn) G.Spawn(*Who); for (uint32_t I = 1; I < 64; ++I) P.Known[I] = bool(ById[I]); Gather();
        Writer W; W.Byte(Welcome), W.Var(Who->Id); Say(P, W); Tell(P, *Who); for (uint32_t K = 1; K < 64; ++K) if (Instance* S = Of(K)) { Writer U; U.Byte(Update), U.Var(K); for (int I = 0; I < (int)S->Class.All.size(); ++I) if (Sends(*S, I)) U.Byte(I + 1), Write(U, S->GetAt(I), [](const Instance* X) { return X ? X->Id : 0u; }); U.Byte(0), Say(P, U); }
        std::vector<Instance*> All; G.Root->Walk([&](Instance& I) { if (I.Id >= 64 && !P.Known[I.Id]) All.push_back(&I); }); Vec3 At = Focus(P); auto Far = [&](Instance* I) { return I->IsA("BasePart") ? Length(static_cast<Part*>(I)->Look().Position - At) : I->World ? 1e6f : 0.f; }; std::vector<std::pair<float, Instance*>> Sorted; for (auto* I : All) Sorted.push_back({Far(I), I}); std::stable_sort(Sorted.begin(), Sorted.end(), [](auto& A, auto& B) { return A.first < B.first; }); P.Queue.clear(); for (auto& [D, I] : Sorted) P.Queue.push_back(I); // Сначала ближнее
        for (auto& [K, C] : G.Physics.Ground.All()) P.Land.push_back(K); std::sort(P.Land.begin(), P.Land.end(), [&](uint64_t A, uint64_t B) { auto D = [&](uint64_t K) { Cell3 C = Terrain::FromKey(K); return Length((Vec3{(float)C.X, (float)C.Y, (float)C.Z} + Vec3{.5f, .5f, .5f}) * 128.f - At); }; return D(A) < D(B); }); Ground = G.Physics.Ground.Version;
    }
    Vec3 Focus(const Peer& P) const { if (auto* W = static_cast<Player*>(P.Who.Get()); W && W->Character) return Game::Pivot(*W->Character).Position; Vec3 At{}; G.Space->Walk([&](Instance& I) { if (I.Class.Name == std::string_view("SpawnLocation")) At = static_cast<Part&>(I).Look().Position; }); return At; }
    void Feed(Peer& P) { // Подсыпать в поток столько, сколько он успевает отправлять
        while (P.Line.Unsent() < 24000 && (!P.Queue.empty() || !P.Land.empty())) {
            for (int N = 0; N < 24 && !P.Queue.empty(); ++N) { Ref<Instance> I = P.Queue.front(); P.Queue.pop_front(); if (I->Id) Tell(P, *I); }
            if (!P.Land.empty()) { uint64_t K = P.Land.front(); P.Land.erase(P.Land.begin()), P.Soil.insert(K); auto D = G.Physics.Ground.Pack(Terrain::FromKey(K)); Writer W; W.Byte(Soil), W.Raw(K), W.Bytes(D.data(), D.size()), Say(P, W); }
        }
        if (!P.Whole && P.Queue.empty() && P.Land.empty()) { P.Whole = true; Writer W; W.Byte(Done), Say(P, W); }
    }
    void Grant(Part& P, Player* To) { // Передать сборку под управление игрока или вернуть серверу
        std::vector<Part*> All{&P}; if (P.Body >= 0) { G.Physics.Regroup(); if (auto* L = G.Physics.PartsOf(P.Body)) { All.clear(); for (int B : *L) if (Part* Q = G.Of(B)) All.push_back(Q); } }
        for (Part* Q : All) { Player* Old = static_cast<Player*>(Q->Keeper.Get()); Q->Keeper = To, Q->Remote = To && To != G.Me, Q->Settle(); if (!Q->Id) continue; for (auto& [K, R] : Peers) if (R->Who && Knows(*R, Q->Id) && (R->Who == To || R->Who == Old)) { Writer W; W.Byte(Own), W.Var(Q->Id), W.Byte(R->Who == To), Say(*R, W); } }
    }

    // ---------- Движение ----------
    void PutMotion(Writer& W, uint32_t Id, const Motion& M, Vec3 Origin) { // 22-27 байт на тело вместо 56
        Vec3 D = (M.P - Origin) * 32; bool Near = std::max({std::fabs(D.X), std::fabs(D.Y), std::fabs(D.Z)}) < 32000; bool Still1 = Dot(M.V, M.V) < 1e-4f, Flat = Dot(M.W, M.W) < 1e-4f; W.Var(uint64_t(Id) << 4 | (M.Falls ? 8 : 0) | (Flat ? 4 : 0) | (Still1 ? 2 : 0) | (Near ? 1 : 0)); auto S = [&](float V, float K) { W.Raw((int16_t)std::clamp(V * K, -32767.f, 32767.f)); };
        if (Near) S(D.X, 1), S(D.Y, 1), S(D.Z, 1); else W.Raw(M.P); PackTurn(W, M.Q); if (!Still1) S(M.V.X, 32), S(M.V.Y, 32), S(M.V.Z, 32); if (!Flat) S(M.W.X, 256), S(M.W.Y, 256), S(M.W.Z, 256);
    }
    bool GetMotion(Reader& R, uint32_t& Id, Motion& M, Vec3 Origin) { uint64_t H = R.Var(); Id = uint32_t(H >> 4), M.Falls = H & 8; auto S = [&](float K) { return R.Raw<int16_t>() * K; }; if (H & 1) M.P.X = S(1 / 32.f), M.P.Y = S(1 / 32.f), M.P.Z = S(1 / 32.f), M.P += Origin; else M.P.X = R.Real(), M.P.Y = R.Real(), M.P.Z = R.Real(); M.Q = UnpackTurn(R); if (!(H & 2)) M.V.X = S(1 / 32.f), M.V.Y = S(1 / 32.f), M.V.Z = S(1 / 32.f); if (!(H & 4)) M.W.X = S(1 / 256.f), M.W.Y = S(1 / 256.f), M.W.Z = S(1 / 256.f); return !R.Bad && Finite(M.P) && std::max({std::fabs(M.P.X), std::fabs(M.P.Y), std::fabs(M.P.Z)}) < 1e6f; }
    static bool Guessed(const Motion& Old, const Motion& New, float T, Vec3 G0, float Far) { float E = .06f + Far * .0015f; Vec3 D = Old.At(T, G0) - New.P; Quat A = Old.Turned(T); return Dot(D, D) < E * E && std::fabs(A.X * New.Q.X + A.Y * New.Q.Y + A.Z * New.Q.Z + A.W * New.Q.W) > .9994f && Length(Old.V + (Old.Falls ? G0 * T : Vec3{}) - New.V) < 2 + Far * .02f; } // Клиент и сам угадал бы это место
    void Flush(int Id, Peer& P) { // Движение: сначала самое важное, лишнее не шлём
        std::vector<uint8_t> Out; size_t Left = size_t(Budget / Rate); const Vec3 At = G.Mode == Role::Server ? Focus(P) : G.Me && G.Me->Character ? Game::Pivot(*G.Me->Character).Position : Vec3{}, Origin{std::round(At.X / 256) * 256, std::round(At.Y / 256) * 256, std::round(At.Z / 256) * 256}; const Vec3 G0 = G.Physics.GravityForce; struct One { float Rank; uint32_t Id; const Motion* M; }; std::vector<One> List; std::unordered_map<uint32_t, Motion> Mine;
        if (G.Mode == Role::Server) { if (P.Who) for (auto& [K, M] : Movers) { if (!M.Now || !Knows(P, K)) continue; auto* Q = static_cast<Part*>(Of(K)); if (Q->Keeper && Q->Keeper.Get() == P.Who.Get()) continue; auto& T = P.Told[K]; float Far = Length(M.M.P - At), Age = float(Clock - T.Time); if (T.Turn && Guessed(T.M, M.M, Age, G0, Far) && (T.Sure || Age < std::max(.25f, P.Line.Lag * 2))) { T.Rank = 0, ++Stats.Skipped; continue; } T.Rank += (Q->Look().Size.X + Q->Look().Size.Y + Q->Look().Size.Z + 4) / (12 + Far); List.push_back({T.Rank, K, &M.M}); } }
        else if (G.Me) for (uint32_t K : Owned) if (auto* Q = static_cast<Part*>(Of(K)); Q && Q->Body >= 0 && !Q->Remote && !Q->Fixed && G.Physics.All()[Q->Body].Host == Q->Body) { auto& X = G.Physics[Q->Body]; Motion M{X.Position, X.Rotation, X.Velocity, X.Spin, false}; auto& T = P.Told[Q->Id]; if (T.Turn && (T.Sure || Clock - T.Time < std::max(.2f, P.Line.Lag * 2)) && Guessed(T.M, M, float(Clock - T.Time), G0, 0)) continue; Mine[Q->Id] = M, List.push_back({1, Q->Id, nullptr}); }
        for (auto& O : List) if (!O.M) O.M = &Mine[O.Id]; std::sort(List.begin(), List.end(), [](auto& A, auto& B) { return A.Rank != B.Rank ? A.Rank > B.Rank : A.Id < B.Id; }); size_t K = 0;
        for (int N = 0; N < 64; ++N) { // Пакеты, пока есть что сказать
            Writer Q; Flight F; if (K < List.size() && Left > 200) { Q.Raw(float(Clock)), Q.Raw(Origin); while (K < List.size() && Q.Data.size() < 1000 && Left > 40) { auto& O = List[K++]; size_t Was = Q.Data.size(); PutMotion(Q, O.Id, *O.M, Origin), Left -= std::min(Left, Q.Data.size() - Was); auto& T = P.Told[O.Id]; T.M = *O.M, T.Time = Clock, T.Rank = 0, T.Sure = false, T.Turn = Turn, F.What.push_back({O.Id, Turn}); } }
            bool Has = !F.What.empty(); if (!P.Line.Pack(Clock, Out, Has ? &Q.Data : nullptr, P.Line.Fresh || (!N && Turn % 15 == 0))) break; if (Has) { F.Seq = P.Line.Seq, P.Flights.push_back(std::move(F)); if (P.Flights.size() > 200) P.Flights.pop_front(); } Stats.Out += Out.size(); if (Send) Send(Id, Out.data(), Out.size());
        }
    }
    void Moves(Peer& P, Reader& R) { // Пришли данные о движении
        double Time = R.Raw<float>(); Vec3 Origin{R.Real(), R.Real(), R.Real()}; if (R.Bad) return; if (G.Mode == Role::Client) { Skew = std::min(Skew + .0005, Clock - Time); Time += Skew; } else Time = Clock; // Skew - разница часов: самое быстрое письмо ближе всего к правде
        while (R.P < R.End) {
            uint32_t Id; Motion M; if (!GetMotion(R, Id, M, Origin)) return; Instance* I = Of(Id); if (!I || !I->IsA("BasePart")) continue; Part& Q = *static_cast<Part*>(I); if (Q.Body < 0) continue;
            if (G.Mode == Role::Server) { // Игрок вправе двигать только своё и не быстрее разумного
                if (!P.Who || Q.Keeper.Get() != P.Who.Get()) continue; Frame Now = Q.Place(); auto It = Guides.find(Id); float Age = It == Guides.end() ? .1f : std::clamp(float(Clock - It->second.Time), 1 / 60.f, 1.f), Far = Length(M.P - Now.Position); bool Ok = Allow ? Allow(*static_cast<Player*>(P.Who.Get()), Q, {M.P, M.Q}) : Far < MaxSpeed * (Age + .15f) + 6 && Length(M.V) < MaxSpeed * 1.5f; if (!Ok) { Writer W; W.Byte(Update), W.Var(Id); int K = I->IndexOf("CFrame"); W.Byte(K + 1), Write(W, I->GetAt(K), [](const Instance*) { return 0u; }), W.Byte(0), Say(P, W); continue; }
                M.Falls = false;
            } else if (!Q.Remote) continue;
            Guides[Id] = {M, Time};
        }
    }
    void Follow(float Dt) { // Вести чужие тела по предсказанию, мягко исправляя расхождение
        const Vec3 G0 = G.Physics.GravityForce; const bool Main = G.Mode == Role::Server;
        for (auto It = Guides.begin(); It != Guides.end();) {
            Instance* I = Of(It->first); Part* Q = I && I->IsA("BasePart") ? static_cast<Part*>(I) : nullptr; if (!Q || Q->Body < 0 || !Q->Remote || (Q->Fixed && Main)) { It = Guides.erase(It); continue; }
            const float Age = float(Clock - It->second.Time); Motion M = It->second.M; if (Main && Age > .25f) M.V = M.W = {}; float T = std::min(Age, Main ? .1f : 5.f); // От игрока давно ничего не было - тело останавливается
            Vec3 To = M.At(T, G0), V = M.V + (M.Falls ? G0 * T : Vec3{}); Quat R = M.Turned(T); const auto& B = G.Physics[Q->Body]; Vec3 D = To - B.Position; float L = Length(D); Quat E = R * B.Rotation.Conjugate(); if (E.W < 0) E = {-E.X, -E.Y, -E.Z, -E.W}; Vec3 A = Vec3{E.X, E.Y, E.Z} * 2;
            if (Q->Fixed) { const float K = std::min(1.f, Dt * 12); if (L > 12 + Length(V) * .25f || E.W < .3f) G.Physics.Shift1(Q->Body, {To, R}); else if (L > 1e-3f || E.W < .999999f) G.Physics.Shift1(Q->Body, {B.Position + V * std::min(Dt, .1f) + (D - V * std::min(Dt, .1f)) * K, B.Rotation.Turn(A * std::min(1.f, K + (Dot(M.W, M.W) > 0 ? .5f : 0)))}); ++It; continue; }
            if (L > 12 + Length(V) * .25f || E.W < .3f) G.Physics.MoveTo(Q->Body, {To, R}), G.Physics.SetVelocity(Q->Body, V, M.W); else { bool Rest1 = L < .01f && Dot(A, A) < 1e-5f && Dot(V, V) < 1e-4f && Dot(M.W, M.W) < 1e-4f; G.Physics.Steer(Q->Body, Rest1 ? Vec3{} : V + D * 12, Rest1 ? Vec3{} : M.W + A * 12); }
            if (Main && Age > 1) { G.Physics.SetVelocity(Q->Body, {}, {}), It = Guides.erase(It); continue; } ++It;
        }
    }

    // ---------- Сообщения ----------
    void Handle(int Id, Peer& P, Reader& R) {
        const int T = R.Byte();
        if (G.Mode == Role::Server) { // От клиента принимаем только просьбу войти и события
            if (T == Hello && !P.Who) { uint32_t M = R.Raw<uint32_t>(); std::string Name = R.Text(64); double User = R.Raw<double>(); std::string Pass = R.Text(4096); if (R.Bad) return; const char* Why = M != Mark() ? "Версия игры отличается от серверной" : !std::isfinite(User) || (Accept && !Accept(Id, Name, User, Pass)) ? "Сервер не пустил" : nullptr; if (Why) { Writer W; W.Byte(Refuse), W.Text(Why), Say(P, W), Flush(Id, P); return; } Welcome1(Id, P, Name, User); }
            else if (T == Event && P.Who) { P.Events = std::max(0.f, P.Events - float(Clock - LastEvent[Id]) * 100), LastEvent[Id] = Clock; if (++P.Events > 200) return; Instance* E = Of((uint32_t)R.Var()); Values V{Ref<Instance>(P.Who)}; if (E && E->Class.Name == std::string_view("RemoteEvent") && Knows(P, E->Id) && Unpack(R, V)) E->Fire("OnServerEvent", V); } // Не больше 100 событий в секунду
            return;
        }
        auto Fill = [&](Instance& I) { for (int K; (K = R.Byte()) && !R.Bad;) { Value V = Read(R, [&](uint64_t X) { return Of((uint32_t)X); }); if (R.Bad || --K >= (int)I.Class.All.size()) { R.Bad = true; return; } if (I.Class.All[K]->Flags & Property::Motion) { Guides.erase(I.Id); auto& Q = static_cast<Part&>(I); if (auto* F = std::get_if<Frame>(&V); F && Q.Fixed && Q.Body >= 0 && !Q.Joints.empty() && Finite(F->Position)) G.Physics.Shift1(Q.Body, *F), I.Changed(K); else I.SetAt(K, V); if (Q.Remote && Q.Body >= 0) G.Physics.Steer(Q.Body, {}, {}); } else I.SetAt(K, V); } }; // Точное место от сервера: дальше тело стоит
        switch (T) {
            case Welcome: MyId = (uint32_t)R.Var(); break; case Refuse: if (Joined) Joined(false, R.Text()); break;
            case Spawned: { uint32_t K = (uint32_t)R.Var(), C = (uint32_t)R.Var(), Up = (uint32_t)R.Var(); if (R.Bad || C >= Classes().size() || K < 64 || K > (1u << 24)) return; const ClassInfo& Ci = Classes()[C]; Ref<Instance> I = Ci.Make(Ci); I->Host = &G; Links(*I, R), Fill(*I); bool Mine = R.Byte(); if (R.Bad) return; if (Instance* Old = Of(K)) Old->Id = 0, Old->Destroy(); Bind(*I, K); if (I->IsA("BasePart")) { auto& Q = static_cast<Part&>(*I); Q.Remote = !Mine; if (Mine) Q.Keeper = G.Me, Owned.insert(K); Q.Settle(); }
                Instance* A = Of(Up); if (A) I->SetParent(A); else Orphans.push_back(I); for (auto It = Later.begin(); It != Later.end();) if (It->Need == K) { Ref<Instance> H = It->Holder; if (H) H->SetAt(It->Index, I); It = Later.erase(It); } else ++It; ++Stats.Objects; if (I->IsA("Player")) G.Players->Fire("PlayerAdded", {I}); if (K == MyId) { G.Me = static_cast<Player*>(I.Get()); if (!G.Me->Find("PlayerGui")) G.Create("PlayerGui", G.Me), G.Create("Backpack", G.Me), G.Create("PlayerScripts", G.Me); if (Joined) Joined(true, ""); } if (I->IsA("Humanoid") && G.Me && G.Me->Character && I->Inside(G.Me->Character.Get())) G.View->Subject = I.Get(); break; }
            case Update: { uint32_t K = (uint32_t)R.Var(); Instance* I = Of(K); if (!I || I->Dead) return; Ref<Instance> Keep = I; Reader Again = R; Links(*I, Again); Fill(*I); if (I == G.Me && G.Me->Character) { G.View->Subject = G.Me->Character->FindOf("Humanoid"); if (Seen != G.Me->Character.Get()) Seen = G.Me->Character.Get(), G.Me->Fire("CharacterAdded", {Ref<Instance>(G.Me->Character)}); } break; }
            case Parent: { Instance *I = Of((uint32_t)R.Var()), *A = Of((uint32_t)R.Var()); if (I && A && !I->Dead) I->SetParent(A); break; }
            case Remove: { uint32_t K = (uint32_t)R.Var(); if (Ref<Instance> I = Of(K)) { I->Walk([&](Instance& C) { if (C.Id) ById[C.Id] = nullptr, C.Id = 0; }); I->Destroy(); } break; }
            case Event: { Instance* E = Of((uint32_t)R.Var()); Values V; if (E && Unpack(R, V)) E->Fire("OnClientEvent", V); break; }
            case Soil: { uint64_t K = R.Raw<uint64_t>(); if (!R.Bad) G.Physics.Ground.Unpack(Terrain::FromKey(K), R.P, R.Left()), G.Physics.Disturb(Corner(K), Corner(K) + Vec3{128, 128, 128}); break; }
            case Own: { Instance* I = Of((uint32_t)R.Var()); bool Mine = R.Byte(); if (I && I->IsA("BasePart")) { auto& Q = static_cast<Part&>(*I); Q.Remote = !Mine; if (Mine) Q.Keeper = G.Me, Owned.insert(I->Id); else Q.Keeper = nullptr, Owned.erase(I->Id); Q.Settle(); } break; }
            case Done: Ready = true; if (G.Me) G.ShowGui(*G.Me); break;
        }
    }
    static Vec3 Corner(uint64_t K) { Cell3 C = Terrain::FromKey(K); return Vec3{(float)C.X, (float)C.Y, (float)C.Z} * 128.f; }
    void Links(Instance& I, Reader R) { // Свойство может указывать на объект, который ещё в пути: запоминаем и подставим, когда он придёт
        for (int K; (K = R.Byte()) && !R.Bad;) { uint32_t Need = 0; Value V = Read(R, [&](uint64_t X) { if (X && !Of((uint32_t)X)) Need = (uint32_t)X; return (Instance*)nullptr; }); if (!R.Bad && Need && K <= (int)I.Class.All.size() && Later.size() < 10000) Later.push_back({Weak(&I), K - 1, Need}); }
    }
    std::set<uint32_t> Owned; struct Wait { Weak Holder; int Index; uint32_t Need; }; std::vector<Wait> Later; std::vector<Ref<Instance>> Orphans; uint32_t MyId = 0; Instance* Seen = nullptr; std::unordered_map<int, double> LastEvent;
};

} // namespace Frozen
