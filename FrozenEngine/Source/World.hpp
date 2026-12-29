#pragma once
#include "Jobs.hpp"
#include "Shapes.hpp"
#include "Terrain.hpp"
#include "Tree.hpp"
#include <bit>
#include <functional>
#include <memory>
#include <numeric>
#include <unordered_map>

namespace Frozen {

struct Properties {
    Shape Kind = Shape::Box;
    Vec3 Position{}, Size{1, 1, 1}; // Position - центр габаритной коробки; у шара диаметр = Size.X, у плоскости толщина = 0.1
    Quat Rotation{};
    Vec3 Velocity{}, Spin{}, Color{.8f, .8f, .8f};
    float Transparency = 0;     // 0 - обычный, 1 - полностью прозрачный
    float Slipperiness = .4f;   // 0 - шершавый, 1 - идеально скользкий, меньше 0 - цепкий
    float Bounce = 0, Density = 1;
    int Model = 0;              // Номер модели (Kind = Hull) или 0
    uint8_t Material = 0, Team = 0; // Team - группа столкновений от 0 до 31
    bool Anchored = false;      // Несдвигаемый. У неподвижного тела Velocity двигает то, что на нём лежит, как лента транспортёра
    bool Gravity = true;        // Действует ли гравитация
    bool Collide = true;        // Сталкивается ли с другими
    bool Touch = false;         // Нужны ли события касания
    bool Query = true;          // Видят ли его лучи
    bool Shadow = true;         // Отбрасывает ли тень
    bool Kinematic = false;     // Движется только своей скоростью и ничему не уступает: лифт, платформа, чужой игрок по данным из сети
    bool Upright = false;       // Столкновения не поворачивают: персонаж
    uint16_t Skin = 0;          // Номер картинки поверх модели или 0
};

struct alignas(32) Card { Mat3 Basis; Sym3 InvInertia; float Grip = 0, Leap = 0, InvMass = 0; Vec3 Place, Arm; }; // 24 числа подряд - всё, что нужно решателю: Grip = корень(1 - Slipperiness), Leap = Bounce, Place = Position, Arm = Place - центр масс сборки

struct Body : Properties, Card {
    Sym3 InvLocal; Vec3 Mid, Low, High; // Обратная инерция и центр масс в осях тела. У корня сборки - для всей сборки
    std::shared_ptr<const Geometry> Form;
    float Radius = 0, Timer = 0;
    uint32_t Stamp = 0, Look = 0, Posed = 0; // Версии мира, в которых тело сдвинулось, ему меняли свойства и для которой посчитано место части сборки
    int Host = 0, Set = -1, Rank = 0; // Корень сборки, номер сборки и место в ней
    bool Alive = false, Asleep = false, Fixed = false, Wet = false; // Fixed - закреплено само или через сварку, Wet - касается воды
    bool Idle() const { return Fixed || Asleep; }
    Vec3 Center() const { return Place - Arm; }
    Vec3 VelocityAt(Vec3 P) const { return Velocity + Cross(Spin, P - Center()); }
    void Apply(Vec3 J, Vec3 P) { Velocity += J * InvMass; Spin += InvInertia * Cross(P - Center(), J); }
    float InnerRadius() const { return Kind == Shape::Sphere ? Radius : std::max(Form->Inner, 0.f); } // Шар вокруг центра коробки, целиком лежащий внутри тела
    bool Contains(Vec3 P) const {
        P = Basis.ToLocal(P - Place);
        if (Kind == Shape::Sphere) return Length(P) < Radius;
        for (int I = 0; I < Form->Faces; ++I) if (Dot(Form->Normal(I), P) >= Form->Offset(I)) return false;
        return true;
    }
    void Bound() { // Габариты по повороту
        if (Kind == Shape::Sphere) { Vec3 R{Radius, Radius, Radius}; Low = Place - R, High = Place + R; return; }
        const Geometry& G = *Form;
        if (Kind == Shape::Box || Kind == Shape::Plane) {
            Vec3 H = Size / 2; auto At = [&](float Vec3::*K) { return std::fabs(Basis.A.*K) * H.X + std::fabs(Basis.B.*K) * H.Y + std::fabs(Basis.C.*K) * H.Z; };
            Vec3 E{At(&Vec3::X), At(&Vec3::Y), At(&Vec3::Z)}; Low = Place - E, High = Place + E; return;
        }
        Wv A{1e30f, 1e30f, 1e30f}, B{-1e30f, -1e30f, -1e30f};
        for (int I = 0; I < G.Wp; I += Lanes) {
            Wv V = Rotate(Basis, Wv::Load(&G.P[I], G.Wp));
            A = {Min(A.X, V.X), Min(A.Y, V.Y), Min(A.Z, V.Z)}, B = {Max(B.X, V.X), Max(B.Y, V.Y), Max(B.Z, V.Z)};
        }
        Low = Place + Vec3{Least(A.X), Least(A.Y), Least(A.Z)}, High = Place + Vec3{Most(B.X), Most(B.Y), Most(B.Z)};
    }
    void Sync() { Basis = Rotation.ToMatrix(), Place = Position, Arm = -(Basis * Mid); if (InvMass > 0) InvInertia = InvLocal.Turn(Basis); } // Всё, что зависит от поворота
};

struct Light {
    enum Type : uint8_t { Sun, Point, Spot };
    Type Kind = Sun;
    Vec3 Position{}, Direction{0, -1, 0}, Color{1, 1, 1}; // Яркость задаётся величиной Color (можно > 1)
    float Range = 20, Angle = .5f; // Angle - половина угла конуса в радианах
    bool Shadows = true, Enabled = true;
    bool operator==(const Light&) const = default;
};

struct Contact { Vec3 La, Lb; float Gap = 0, Pn = 0; }; // Точка в осях тел A и B, зазор и накопленный импульс
struct Manifold { // Живёт, пока габариты тел пересекаются. Count = 0 - касания нет, но помним разделяющую ось
    uint64_t Key = 0; uint32_t Stamp = 0, Look = 0; int A = 0, B = 0, Count = 0, Axis = 0; // Key = 0 - место свободно. Axis: 0 - нет, 1 + F - грань A, 1001 + F - грань B
    const Soil* Ground = nullptr; bool Posed = false, Sensor = false, Was = false, Deep = false; // Ground - готовые точки касания рельефа, Sensor - только события, Was - касались на прошлом шаге, Deep - тела сильно вложены
    Vec3 N; float Pt = 0, Pu = 0, Pw = 0, Reach = 0; Vec3 Place; Quat Pose; // Reach - до какого зазора искали касания, N - нормаль от A к B в осях B, Pt, Pu, Pw - импульсы трения и кручения, Place и Pose - взаимное положение при расчёте
    Contact C[4];
};
struct Touching { int A, B; bool Begin; }; // Событие касания

class World {
public:
    static constexpr int Reserved = 3 * (int)Material::Count, Capacity = 1 << 20; // Первые номера - рельеф: по три площадки касания на каждый материал
    std::vector<Light> Lights;
    Terrain Ground;                 // Рельеф. Пустой ничего не стоит
    Vec3 GravityForce{0, -9.81f, 0};
    float Unit = 1;                 // Размер обычного предмета: от него зависят допуски физики. Для мира в "стадах" - 3
    float WaterDensity = 1;         // Тела плотнее тонут, легче - всплывают
    bool Sleeping = true;           // Засыпают ли неподвижные тела
    float KillHeight = -500;        // Упавшие ниже объекты удаляются
    int SubSteps = 4, Threads = 0;  // Threads - число потоков, 0 - все ядра. Подшагов при сильной гравитации и небольшом числе касаний станет вдвое больше: высокие стопки не шатаются
    uint32_t Filter[32];            // Filter[A] бит B - сталкиваются ли группы A и B
    uint32_t Version = ++Counter;   // Уникальный номер состояния мира: по нему рендерер узнаёт об изменениях
    std::vector<Touching> Events;   // Касания, начавшиеся и закончившиеся за последний шаг (для тел с Touch)
    std::vector<int> Fallen;        // Тела, удалённые за последний шаг из-за KillHeight
    bool Watched = false; std::vector<int> Altered; uint32_t Epoch = 0; // Если Watched, сюда пишутся тела, которые появились, исчезли, уснули, проснулись, переставлены или изменили свойства: рендерер обновляет только их. Epoch растёт при Clear

    World() { std::fill_n(Filter, 32, ~0u), Clear(); }
    World(World&&) noexcept = default; World& operator=(World&&) noexcept = default; // Мир можно переместить, но не скопировать
    int Add(const Properties& P) {
        int Id = 0;
        if (Free.empty()) { if (Bodies.size() >= Capacity) return -1; Id = (int)Bodies.size(), Bodies.emplace_back(), Next.push_back(Id), Slot.push_back(0), Places.push_back(0); }
        else Id = Free.back(), Free.pop_back();
        Body& B = Bodies[Id]; B = {}, static_cast<Properties&>(B) = P, B.Alive = true, B.Host = Id, B.Fixed = P.Anchored;
        Places[Id] = (int)Order.size(), Order.push_back(Id), Setup(B), Enlist(Id), Disturb(B.Low, B.High);
        return Id;
    }
    void Remove(int Id) {
        Body& B = Bodies[Id]; if (Id < Reserved || !B.Alive) return;
        if (auto It = Bonds.find(Id); It != Bonds.end()) { std::vector<int> All = It->second; for (int K : All) Unweld(Id, K); }
        Regroup(), Rouse(Id), Dismiss(Id), Disturb(B.Low, B.High);
        Alter(Id), B.Alive = false, B.Form = nullptr, B.Stamp = B.Look = Version = ++Counter, Dying.push_back(Id);
        int Last = Order.back(), At = Places[Id]; Order[At] = Last, Places[Last] = At, Order.pop_back();
    }
    void Clear() {
        Bodies.assign(Reserved, {}), Next.assign(Reserved, 0), Slot.assign(Reserved, 0), Places.assign(Reserved, 0);
        for (int I = 0; I < Reserved; ++I) Bodies[I].Host = I, Bodies[I].Fixed = true, Bodies[I].Grip = std::sqrt(Materials[I / 3].Friction), Bodies[I].Leap = 0;
        for (auto* V : {&Free, &Order, &Live, &Holes, &Pairs, &Past, &Dying, &Loose}) V->clear();
        Contacts.clear(), Table.clear(), Links.clear(), Lights.clear(), Still.Clear(), Sets.clear(), Bonds.clear(), Events.clear(), Fallen.clear(), Dozing = 0, Fresh = 0, Stirred = false, Version = ++Counter, Altered.clear(), ++Epoch;
    }

    // ---------- Правка ----------
    template <class Fn> void Change(int Id, Fn&& Do) { // Правка любых свойств на лету. Дорого обходятся только размер, форма, плотность и закрепление
        Body& B = Bodies[Id]; Follow(Id); Properties Old = B; Do(static_cast<Properties&>(B)); Properties New = B;
        Frame To{New.Position, New.Rotation}; bool Moved = !(New.Position == Old.Position && New.Rotation == Old.Rotation);
        if (Moved) static_cast<Properties&>(B).Position = Old.Position, B.Rotation = Old.Rotation;
        if (New.Kind != Old.Kind || !(New.Size == Old.Size) || New.Model != Old.Model || New.Density != Old.Density || New.Anchored != Old.Anchored || New.Kinematic != Old.Kinematic || New.Upright != Old.Upright) Rebuild(Id);
        else B.Grip = std::sqrt(std::max(0.f, 1 - B.Slipperiness)), B.Leap = B.Bounce;
        if (!(New.Velocity == Old.Velocity && New.Spin == Old.Spin)) SetVelocity(Id, New.Velocity, New.Spin);
        if (New.Collide != Old.Collide || New.Team != Old.Team || New.Gravity != Old.Gravity || New.Slipperiness != Old.Slipperiness) Wake(Id);
        if (Moved) MoveTo(Id, To);
        B.Look = Version = ++Counter, Alter(Id);
    }
    void Shift1(int Id, const Frame& To) { if (Bodies[Id].Fixed) Regroup(), Place(Id, To); else MoveTo(Id, To); } // Только одну часть неподвижной сборки, остальные стоят
    void MoveTo(int Id, const Frame& To) { // Мгновенно переставить тело вместе со сборкой. Дёшево: годится для тысяч тел каждый кадр
        Regroup(); Body& B = Bodies[Id];
        if (B.Fixed && Bonds.count(Id)) { // Неподвижная сборка: двигаем все сваренные части
            Frame Delta = To * Frame{B.Position, B.Rotation}.Inverse();
            for (int I : Connected(Id)) Place(I, Delta * Frame{Bodies[I].Position, Bodies[I].Rotation});
        } else Place(B.Host, B.Host == Id ? To : To * Sets[Bodies[B.Host].Set]->Local[B.Rank].Inverse());
    }
    std::vector<int> Mates(int Id) { Regroup(); if (auto* P = PartsOf(Id)) return *P; return Bonds.count(Id) ? Connected(Id) : std::vector<int>{Id}; } // Все части той же сборки, и неподвижной тоже
    void Wake(int Id) { const Body& B = Bodies[Id = Bodies[Id].Host]; Rouse(Id), Stirred = true; if (B.Fixed) Disturb(B.Low, B.High); } // Будит тело, всех, кто уснул вместе с ним, а у неподвижного - всех, кто на нём лежит
    void Disturb(Vec3 Low, Vec3 High) { // Рядом что-то поставили, убрали или перекопали: разбудить спящих, которых это задело
        if (!Dozing) return;
        std::vector<int> Hit; Still.Touch(Low, High, [&](int I) { if (Bodies[I].Asleep) Hit.push_back(I); });
        for (int I : Hit) Rouse(I);
    }
    void Push(int Id, Vec3 Impulse, Vec3 At) { Regroup(), Wake(Id), Bodies[Bodies[Id].Host].Apply(Impulse, At); }
    void SetVelocity(int Id, Vec3 Linear, Vec3 Angular) { Regroup(), Wake(Id); Body& R = Bodies[Bodies[Id].Host]; R.Velocity = Linear, R.Spin = Angular, Version = ++Counter; }
    void Steer(int Id, Vec3 Linear, Vec3 Angular) { // То же для тел, которыми управляют каждый шаг: если тело не спит, работы почти нет
        const int H = Bodies[Id].Host; Body& R = Bodies[H]; if (R.Asleep || R.Fixed || !Loose.empty()) { if (!R.Fixed && !(R.Velocity == Linear && R.Spin == Angular)) SetVelocity(Id, Linear, Angular); return; }
        R.Velocity = Linear, R.Spin = Angular; if (Fresh == Version && Slot[H]) Spans[Slot[H] - 1] = Bounds(R, H, Pace);
    }
    void Weld(int A, int B) { // Жёсткое соединение: части становятся одним телом
        if (A == B || std::count(Bonds[A].begin(), Bonds[A].end(), B)) return;
        Bonds[A].push_back(B), Bonds[B].push_back(A), Loose.push_back(A), Loose.push_back(B);
    }
    void Unweld(int A, int B) {
        for (auto [X, Y] : {std::pair{A, B}, {B, A}}) if (auto It = Bonds.find(X); It != Bonds.end()) { std::erase(It->second, Y); if (It->second.empty()) Bonds.erase(It); }
        Loose.push_back(A), Loose.push_back(B);
    }
    void Regroup() { // Пересобрать сборки, которых коснулись Weld и Unweld
        if (Loose.empty()) return;
        std::vector<int> Work; Work.swap(Loose);
        for (size_t K = 0; K < Work.size(); ++K) { // Сначала распускаем старые сборки
            int R = Bodies[Work[K]].Host; if (!Bodies[Work[K]].Alive || Bodies[R].Set < 0) continue;
            Rouse(R), Dismiss(R); for (int I : Sets[Bodies[R].Set]->Parts) Follow(I);
            Body Root = Bodies[R]; auto Old = std::move(Sets[Root.Set]); FreeSets.push_back(Root.Set);
            for (int I : Old->Parts) { Body& B = Bodies[I]; B.Velocity = Root.VelocityAt(B.Place), B.Spin = Root.Spin, B.Host = I, B.Set = -1, B.Rank = 0, Weigh(B), B.Sync(), B.Bound(), Enlist(I), Work.push_back(I); }
        }
        std::vector<char> Seen(Bodies.size());
        for (int Seed : Work) if (Bodies[Seed].Alive && !Seen[Seed]) {
            std::vector<int> All = Connected(Seed); bool Fixed = false; for (int I : All) Seen[I] = 1, Fixed |= Bodies[I].Anchored;
            for (int I : All) { Rouse(I), Dismiss(I), Bodies[I].Fixed = Fixed, Weigh(Bodies[I]), Bodies[I].Sync(); if (Fixed) Bodies[I].Velocity = Bodies[I].Spin = {}; }
            if (Fixed || All.size() == 1) { for (int I : All) Enlist(I); continue; }
            Assemble(All);
        }
        Stirred = true, Version = ++Counter;
    }

    // ---------- Чтение ----------
    const Body& operator[](int Id) const { const_cast<World*>(this)->Follow(Id); return Bodies[Id]; }
    Vec3 NormalAt(int Id, Vec3 P) const { // Нормаль поверхности в точке, куда попал луч
        const Body& B = (*this)[Id]; Vec3 L = B.Basis.ToLocal(P - B.Place); if (B.Kind == Shape::Sphere) return Normalize(P - B.Place);
        int Best = 0; float Top = -1e30f; for (int F = 0; F < B.Form->Faces; ++F) if (float D = Dot(B.Form->Normal(F), L) - B.Form->Offset(F); D > Top) Top = D, Best = F;
        return B.Basis * B.Form->Normal(Best);
    }
    const std::vector<Body>& All() const { return Bodies; } // Включая свободные места: проверяйте Alive. Места частей сборок обновляет operator[]
    const std::vector<int>& Ids() const { return Order; }
    const std::vector<Manifold>& Touches() const { return Contacts; } // Count = 0 - касания нет
    const std::vector<int>* PartsOf(int Id) const { int S = Bodies[Bodies[Id].Host].Set; return S < 0 ? nullptr : &Sets[S]->Parts; } // Части сборки или nullptr
    const std::vector<Frame>* FramesOf(int Id) const { int S = Bodies[Bodies[Id].Host].Set; return S < 0 ? nullptr : &Sets[S]->Local; }
    bool Airborne(int Id) const { int H = Bodies[Id].Host; return H >= (int)Held.size() || Held[H] != Turn; } // На последнем шаге ничего не касалось
    bool Together(const Manifold& M, const Body& A, const Body& B) const { // Летят рядом с одной скоростью и не давят друг на друга: решать тут нечего
        if (A.InvMass <= 0 || B.InvMass <= 0 || A.Wet || B.Wet || A.Gravity != B.Gravity || M.Deep) return false;
        Vec3 V = A.Velocity - B.Velocity, W = A.Spin - B.Spin; if (Dot(V, V) + Dot(W, W) > 1e-6f || Dot(A.Spin, A.Spin) > 1e-6f) return false;
        float Load = 0; for (int I = 0; I < M.Count; ++I) { if (M.C[I].Gap < -Slop * Unit) return false; Load += M.C[I].Pn; } return Load * std::max(A.InvMass, B.InvMass) < .05f * Length(GravityForce) * Pace / Steps; // Держат друг друга на весу - значит, это куча, а не стая
    }
    void Alter(int I) { if (Watched) Altered.push_back(I); } // Сказать рендереру, что тело надо обновить
    int Awake() const { return (int)Live.size(); }
    const std::vector<int>& Moving() const { return Live; } // Корни неспящих сборок
    size_t Bytes() const {
        size_t S = Bodies.capacity() * sizeof(Body) + Contacts.capacity() * sizeof(Manifold) + Table.capacity() * 8 + Links.capacity() * sizeof(Link) + Blocks.capacity() * sizeof(Block) + Nudges.capacity() * sizeof(Nudge) + (Motion.capacity() + Shift.capacity() + Force.capacity() + Damp.capacity()) * 32
            + (Sweep.capacity() + Globes.capacity() + Order.capacity() + Next.capacity() + Slot.capacity() + Places.capacity() + Pairs.capacity() + Past.capacity() + Live.capacity()) * 4 + Spans.capacity() * sizeof(Span) + Still.Bytes();
        for (auto& G : Sets) if (G) S += sizeof(Group) + G->Parts.capacity() * 4 + G->Local.capacity() * sizeof(Frame) + G->Box.Bytes();
        return S;
    }

    void Update(float Elapsed) { // Фиксированный шаг 60 Гц независимо от частоты кадров
        for (Rest = std::min(Rest + Elapsed, .05f); Rest >= Tick; Rest -= Tick) Step(Tick);
    }
    void Step(float Dt) {
        Events.clear(), Fallen.clear(), Regroup(), Still.Tidy();
        if (Live.empty()) return; // Все спят - работы нет
        bool Ready = Fresh == Version && !Stirred && Dt == Pace; // Мир между шагами не меняли: габариты уже готовы
        Version = ++Counter, ++Turn, Pace = Dt;
        int Size = Live.size() < 128 ? 1 : JobPool::Shared().Size(Threads); Team Crew(Size);
        JobPool::Shared().Run(Size, Size, [&](int I) { // Все потоки проходят одну цепочку этапов
            Team::Member Me(Crew, I);
            Me.Once([&] { SortLive(Ready, Dt); });
            Me.Each(Heaps, 1, [&](int From, int To) { for (int H = From; H < To; ++H) FindPairs(H); });
            Me.Each((Before + 511) / 512, 1, [&](int From, int To) { for (int H = From; H < To; ++H) FindGone(H); });
            Me.Once([&] { MergePairs(); });
            Me.Each((int)Riders.size(), 32, [&](int From, int To) { for (int K = From; K < To; ++K) Follow(Riders[K]); }); // Места частей сборок нужны только тем, кто чего-то касается
            Me.Each(Met, 32, [&](int From, int To) { // Точные столкновения
                for (int K = From; K < To; ++K) {
                    Manifold& M = Contacts[Pairs[K]]; const Body &A = Bodies[M.A], &B = Bodies[M.B], &Ha = Bodies[A.Host], &Hb = Bodies[B.Host];
                    M.Sensor = !(A.Collide && B.Collide), Refresh(A, B, (2 * Slop + .3f * Dt) * Unit + Length(Ha.Velocity - Hb.Velocity) * Dt, M);
                    bool Now = false; if (A.Touch || B.Touch) for (int J = 0; J < M.Count; ++J) Now |= M.C[J].Gap < .01f * Unit;
                    Links[K] = {Pairs[K], A.Host, B.Host, int16_t(M.Sensor ? 0 : M.Count), int16_t(Now - M.Was), Together(M, Ha, Hb)}, M.Was = Now;
                }
            });
            Me.Each(Heaps, 1, [&](int From, int To) { for (int H = From; H < To; ++H) Combine(Baskets[H]); });
            Me.Once([&] { BuildIslands(), BuildBlocks(); });
            Solve(Me, Dt);
        });
        Fresh = Version, Past.clear();
        for (size_t I = 0, W = Globes.size() / 4; I < Live.size(); ++I) if (Globes[W + I] < KillHeight) Past.push_back(Live[I]);
        for (int I : Past) { std::vector<int> All{I}; if (auto* P = PartsOf(I)) All = *P; for (int K : All) Fallen.push_back(K), Remove(K); }
    }
    template <class Fn> int RayCast(Vec3 From, Vec3 Dir, float& Distance, Fn&& Allow) const { // Ближайший объект на луче, для которого Allow(номер) = true, или -1. Рельеф лучами проверяет Ground.RayCast
        int Hit = -1;
        auto Try = [&](int I) { // Точная проверка одной части
            const_cast<World*>(this)->Follow(I);
            const Body& B = Bodies[I]; if (!B.Query) return;
            Vec3 O = B.Place - From; float In = 0, Out = Distance, S = Dot(O, Dir), D = S * S - Dot(O, O) + B.Radius * B.Radius;
            if (D < 0) return;
            if (B.Kind == Shape::Sphere) In = S - std::sqrt(D);
            else {
                const Geometry& G = *B.Form; const Wv P = B.Basis.ToLocal(-O), V = B.Basis.ToLocal(Dir); Wf Enter = 0.f, Leave = Distance;
                for (int F = 0; F < G.Wf4; F += Lanes) { // Луч внутри тела между последним входом и первым выходом через плоскости граней
                    Wv N = Wv::Load(&G.N[F], G.Wf4); Wf C = Dot(N, V), H = Wf::Load(&G.N[3 * G.Wf4 + F]) - Dot(N, P); C = Select(Frozen::Max(C, -C) < Wf(1e-8f), 1e-8f, C); Wf T = H / C; Wi Away = C > Wf(0.f);
                    Enter = Frozen::Max(Enter, Select(Away, 0.f, T)), Leave = Frozen::Min(Leave, Select(Away, T, 1e30f));
                }
                In = Frozen::Most(Enter), Out = Least(Leave);
            }
            if (In > 0 && In <= Out && Allow(I)) Hit = I, Distance = In;
        };
        auto Whole = [&](int I) { // Одиночное тело или сборка: тогда луч переводим в её оси
            const Body& B = Bodies[I]; if (B.Set < 0) return Try(I);
            const Group& G = *Sets[B.Set]; G.Box.Pierce(B.Basis.ToLocal(From - B.Place), B.Basis.ToLocal(Dir), Distance, [&](int K) { Try(G.Parts[K]); });
        };
        Still.Pierce(From, Dir, Distance, Whole);
        if (Fresh != Version || !Loose.empty()) { for (int I : Live) Whole(I); return Hit; } // Мир меняли после шага: сводка по живым телам устарела
        const Wv O = From, D = Dir;
        for (int I = 0, Count = (int)Live.size(), W = int(Globes.size() / 4); I < Count; I += Lanes) {
            Wv C = Wv::Load(&Globes[I], W) - O; Wf R = Wf::Load(&Globes[3 * W + I]), T = Dot(C, D);
            for (int M = Bits((Dot(C, C) - T * T <= R * R) & (T + R >= Wf(0.f)) & (T - R <= Wf(Distance))); M; M &= M - 1) if (int K = I + std::countr_zero((unsigned)M); K < Count) Whole(Live[K]);
        }
        return Hit;
    }
    int RayCast(Vec3 From, Vec3 Dir, float& Distance) const { return RayCast(From, Dir, Distance, [](int) { return true; }); }
    template <class Fn> void Overlap(Vec3 Low, Vec3 High, Fn&& Do) const { // Все части, чьи габариты пересекают коробку
        auto Whole = [&](int I) {
            const Body& B = Bodies[I];
            if (B.Set < 0) { if (B.Low.X <= High.X && B.High.X >= Low.X && B.Low.Y <= High.Y && B.High.Y >= Low.Y && B.Low.Z <= High.Z && B.High.Z >= Low.Z) Do(I); return; }
            auto [A, C] = Enclose(B, Low, High); const Group& G = *Sets[B.Set]; G.Box.Touch(A, C, [&](int K) { Do(G.Parts[K]); });
        };
        Still.Touch(Low, High, Whole); for (int I : Live) Whole(I);
    }

private:
    static constexpr float Tick = 1 / 60.f, Slop = .02f, Recovery = 1.5f; // Recovery - с какой скоростью расходятся вошедшие друг в друга тела
    static inline std::atomic<uint32_t> Counter{0};
    struct Group { std::vector<int> Parts; std::vector<Frame> Local; Tree Box; Vec3 Low, High; float Radius = 0; }; // Сборка: места и габариты частей в осях корневой не меняются, поэтому движение сборки не зависит от числа частей
    std::vector<Body> Bodies;
    std::vector<int> Free, Order, Places, Live;  // Places - место тела в Order. Live - корни неспящих подвижных сборок по порядку вдоль оси Along. Только с ними и работает шаг
    std::vector<int> Next, Parent, Slot;         // Next - кольцо уснувших вместе, Parent - группа, Slot - место тела в решателе (0 - неподвижные)
    std::vector<int> Dying, Loose, Riders, FreeSets; // Dying - удалённые номера, ждущие очистки контактов, Loose - тела, чьи сборки надо пересобрать, Riders - части сборок, которые сейчас чего-то касаются
    std::vector<std::unique_ptr<Group>> Sets; std::unordered_map<int, std::vector<int>> Bonds; // Bonds - кто с кем сварен
    std::vector<uint32_t> Held;                  // Шаг, на котором корень последний раз чего-то касался
    std::vector<float> Calm, Sweep, Globes;      // Sweep - габариты живых тел с учётом движения, Globes - их шары после шага (X, Y, Z, R подряд)
    Tree Still;                                  // Неподвижные части и спящие сборки
    struct Link { int Place, A, B; int16_t Count, Event;  bool Idle = false; }; // Краткая запись о паре (A и B - корни): чтобы строить группы и блоки, не читая сами контакты
    struct Bundle { Manifold M; Card A, B; Contact* From[4]; Manifold* Lead; }; // Касания многих частей одной сборки, сведённые к четырём крайним точкам: решателю всё равно, из скольких частей она состоит
    struct Heap { std::vector<int> Pairs, Gone; std::vector<uint64_t> Missing; std::vector<std::pair<int, Soil>> Soils; std::vector<std::pair<int, int>> Runs; std::vector<Bundle> Bundles; int First = 0; }; // Находки по порциям тел: порядок не зависит от числа потоков
    std::vector<Manifold> Contacts; std::vector<Link> Links; std::vector<Heap> Baskets; std::vector<int> Holes, Pairs, Past; // Holes - свободные места в Contacts, Pairs - пары этого шага, Past - прошлого
    int Steps = 4; float Carry = 1; // Подшагов в этом шаге и множитель прошлых импульсов
    int Heaps = 0, Before = 0, Met = 0, Movers = 0, Dozing = 0; Gauge Weary, Bouncy; // Размеры этапов шага. Dozing - сколько сборок спит, Weary - сколько давно неподвижны, Bouncy - есть ли упругие пары
    std::vector<uint64_t> Table;                 // Хеш-таблица: ключ пары (40 бит) и место в Contacts (24 бита)
    float Rest = 0, Pace = 0; uint32_t Turn = 0, Fresh = 0; int Along = 0; bool Stirred = false; // Stirred - кого-то разбудили, список пар надо собрать заново

    // ---------- Сборки ----------
    Single void Follow(int Id) { // Место части сборки по месту корня
        Body& B = Bodies[Id]; if (B.Host == Id) return;
        const Body& R = Bodies[B.Host]; if (B.Posed == R.Stamp) return;
        const Frame& L = Sets[R.Set]->Local[B.Rank]; B.Posed = R.Stamp, B.Position = B.Place = R.Place + R.Basis * L.Position, B.Rotation = (R.Rotation * L.Rotation).Unit(), B.Basis = B.Rotation.ToMatrix();
        B.InvInertia = R.InvInertia, B.InvMass = R.InvMass, B.Arm = B.Place - R.Center(), B.Velocity = R.Velocity, B.Spin = R.Spin, B.Bound();
    }
    std::vector<int> Connected(int Id) const {
        std::vector<int> All{Id}; std::unordered_map<int, bool> Seen{{Id, true}};
        for (size_t K = 0; K < All.size(); ++K) if (auto It = Bonds.find(All[K]); It != Bonds.end()) for (int J : It->second) if (Bodies[J].Alive && !Seen[J]) Seen[J] = true, All.push_back(J);
        std::sort(All.begin(), All.end()); return All;
    }
    void Assemble(const std::vector<int>& All) {
        int Root = All[0]; float Mass = 0; Vec3 Center; Sym3 Inertia; bool Driven = false;
        auto MassOf = [&](const Body& B) { return std::max(B.Density * Volume(B), 1e-9f); };
        for (int I : All) { const Body& B = Bodies[I]; float M = MassOf(B); Mass += M, Center += B.Center() * M; if (M > MassOf(Bodies[Root])) Root = I; }
        Center *= 1 / Mass; Vec3 Momentum, Whirl, Old = Bodies[Root].Spin; auto G = std::make_unique<Group>(); Body& R = Bodies[Root]; Frame Back = Frame{R.Place, R.Rotation}.Inverse(); G->Low = {1e30f, 1e30f, 1e30f}, G->High = -G->Low;
        for (int I : All) {
            Body& B = Bodies[I]; float M = MassOf(B); Vec3 D = B.Center() - Center; Sym3 Own = Tensor(B).Turn(B.Basis);
            Inertia = Inertia + Own + (Sym3::Outer(D) * M).Spread(), Momentum += B.Velocity * M, Whirl += Own * B.Spin + Cross(D, B.Velocity * M);
            Frame L = Back * Frame{B.Place, B.Rotation}; Mat3 T = L.Rotation.ToMatrix(); Vec3 H = B.Size / 2, E = Vec3{std::fabs(T.A.X), std::fabs(T.A.Y), std::fabs(T.A.Z)} * H.X + Vec3{std::fabs(T.B.X), std::fabs(T.B.Y), std::fabs(T.B.Z)} * H.Y + Vec3{std::fabs(T.C.X), std::fabs(T.C.Y), std::fabs(T.C.Z)} * H.Z;
            G->Box.Put((int)G->Parts.size(), L.Position - E, L.Position + E), G->Low = Min(G->Low, L.Position - E), G->High = Max(G->High, L.Position + E), G->Radius = std::max(G->Radius, Length(L.Position) + B.Radius);
            B.Host = Root, B.Rank = (int)G->Parts.size(), B.Posed = 0, G->Parts.push_back(I), G->Local.push_back(L);
        }
        G->Box.Tidy(0);
        Mat3 Back3{Vec3{R.Basis.A.X, R.Basis.B.X, R.Basis.C.X}, Vec3{R.Basis.A.Y, R.Basis.B.Y, R.Basis.C.Y}, Vec3{R.Basis.A.Z, R.Basis.B.Z, R.Basis.C.Z}}; // Обратный поворот корня
        R.InvMass = 1 / Mass, R.InvLocal = Inertia.Inverse().Turn(Back3), R.Mid = R.Basis.ToLocal(Center - R.Place), R.Velocity = Momentum * R.InvMass, R.Spin = Inertia.Inverse() * Whirl, R.Timer = 0;
        for (int I : All) { if (Bodies[I].Upright) R.InvLocal = R.InvInertia = {}, R.Spin = {}; if (Bodies[I].Kinematic) Driven = true; }
        if (Driven) R.InvMass = 0, R.InvLocal = R.InvInertia = {}, R.Velocity = Bodies[Root].Velocity, R.Spin = Old, R.Mid = {}; // Кинематическая сборка вращается вокруг корня
        if (FreeSets.empty()) FreeSets.push_back((int)Sets.size()), Sets.emplace_back();
        R.Set = FreeSets.back(), FreeSets.pop_back(), Sets[R.Set] = std::move(G), R.Sync(), R.Stamp = ++Counter, Enlist(Root);
    }
    static float Volume(const Body& B) { return B.Size.X * B.Size.Y * B.Size.Z * (B.Kind == Shape::Sphere ? .5235988f : B.Form->Base.Volume); }
    static void Weigh(Body& B) { // Масса и инерция одной части
        float Mass = std::max(B.Density * Volume(B), 1e-9f); B.Mid = B.Kind == Shape::Sphere ? Vec3{} : B.Form->Base.Center * B.Size;
        if (B.Fixed || B.Kinematic) { B.InvMass = 0, B.InvLocal = B.InvInertia = {}; if (B.Kinematic) B.Mid = {}; return; }
        B.InvMass = 1 / Mass, B.InvInertia = B.InvLocal = {}; if (!B.Upright) B.InvLocal = Tensor(B).Inverse();
    }
    static Sym3 Tensor(const Body& B) { return ((B.Kind == Shape::Sphere ? Sym3{.05f, 0, 0, .05f, 0, .05f} : B.Form->Base.Second).Scale(B.Size) * std::max(B.Density * Volume(B), 1e-9f)).Spread(); }
    std::pair<Vec3, Vec3> Enclose(const Body& R, Vec3 Low, Vec3 High) const { // Коробка мира в осях тела R
        Vec3 C = R.Basis.ToLocal((Low + High) / 2 - R.Place), H = (High - Low) / 2; auto At = [&](Vec3 A) { return std::fabs(A.X) * H.X + std::fabs(A.Y) * H.Y + std::fabs(A.Z) * H.Z; };
        Vec3 E{At(R.Basis.A), At(R.Basis.B), At(R.Basis.C)}; return {C - E, C + E};
    }
    void Outline(Body& B) const { // Габариты тела или сборки
        if (B.Set < 0) return B.Bound();
        const Group& G = *Sets[B.Set]; Vec3 C = B.Place + B.Basis * ((G.Low + G.High) / 2), H = (G.High - G.Low) / 2; const Mat3& M = B.Basis;
        Vec3 E{std::fabs(M.A.X) * H.X + std::fabs(M.B.X) * H.Y + std::fabs(M.C.X) * H.Z, std::fabs(M.A.Y) * H.X + std::fabs(M.B.Y) * H.Y + std::fabs(M.C.Y) * H.Z, std::fabs(M.A.Z) * H.X + std::fabs(M.B.Z) * H.Y + std::fabs(M.C.Z) * H.Z}; B.Low = C - E, B.High = C + E;
    }

    // ---------- Наборы живых и неподвижных ----------
    void Enlist(int I) { Alter(I); Body& B = Bodies[I]; Slot[I] = 0, Fresh = 0, Outline(B); if (Vec3 R = Vec3{Slop, Slop, Slop} * Unit; B.Idle()) Still.Put(I, B.Low - R, B.High + R), Dozing += B.Asleep; else Next[I] = I, Live.push_back(I); }
    void Dismiss(int I) { if (Slot[I] = 0, Fresh = 0; Bodies[I].Host != I) return; else if (Bodies[I].Idle()) Still.Drop(I), Dozing -= Bodies[I].Asleep; else std::erase(Live, I); }
    void Rouse(int Id) { // Будит всё кольцо
        Bodies[Id].Timer = 0;
        for (int I = Id; Bodies[I].Asleep;) { int After = Next[I]; Dismiss(I), Bodies[I].Asleep = false, Bodies[I].Timer = 0, Enlist(I), Stirred = true, I = After; }
    }
    void Place(int Root, const Frame& To) {
        Body& B = Bodies[Root]; Vec3 Low = B.Low, High = B.High, R = Vec3{Slop, Slop, Slop} * Unit;
        if (B.Asleep) Rouse(Root);
        B.Position = To.Position, B.Rotation = To.Rotation, B.Sync(), Outline(B), B.Timer = 0, B.Stamp = Version = ++Counter, Fresh = 0, Alter(Root);
        if (B.Fixed) Still.Move(Root, B.Low - R, B.High + R);
        if (Dozing) Disturb(Low, High), Disturb(B.Low, B.High);
    }
    void Rebuild(int Id) {
        Body& B = Bodies[Id];
        if (Bonds.count(Id) || B.Set >= 0 || B.Host != Id) { Regroup(), Loose.push_back(Id), Fit(B), Regroup(); return; }
        Rouse(Id), Dismiss(Id), Disturb(B.Low, B.High), B.Fixed = B.Anchored, Setup(B), Enlist(Id), Disturb(B.Low, B.High), Stirred = true;
    }
    bool Rests(int Id) const { return Bodies[Bodies[Id].Host].Idle(); }
    bool Both(const Manifold& M) const { return Rests(M.A) && Rests(M.B); }
    bool Dead(const Manifold& M) const { return (M.A >= Reserved && !Bodies[M.A].Alive) || !Bodies[M.B].Alive; }

public:
    std::function<std::shared_ptr<const Hull>(int Model)> HullOf; // Откуда брать оболочку модели
private:
    void Fit(Body& B) { // Геометрия по форме и размеру: одинаковые тела делят одну
        static std::vector<std::pair<int, std::shared_ptr<const Geometry>>> Pool;
        if (B.Kind == Shape::Sphere) B.Size.Y = B.Size.Z = B.Size.X;
        if (B.Kind == Shape::Plane) B.Size.Y = .1f;
        B.Size = Max(B.Size, {.02f, .02f, .02f}); int Key = B.Kind == Shape::Hull ? B.Model + 100 : (int)B.Kind;
        auto Same = std::find_if(Pool.begin(), Pool.end(), [&](auto& G) { return G.first == Key && G.second->Size == B.Size; });
        if (Same != Pool.end()) B.Form = Same->second, std::swap(*Same, Pool[(Same - Pool.begin()) / 2]); // Частые поднимаются к началу
        else {
            if (Pool.size() >= 256) std::erase_if(Pool, [](auto& G) { return G.second.use_count() == 1; });
            B.Form = std::make_shared<const Geometry>(B.Kind, B.Size, B.Kind == Shape::Hull && HullOf ? HullOf(B.Model) : nullptr);
            if (Pool.size() < 1024) Pool.push_back({Key, B.Form});
        }
        B.Radius = B.Form->Radius;
    }
    void Setup(Body& B) {
        Fit(B), Weigh(B), B.Grip = std::sqrt(std::max(0.f, 1 - B.Slipperiness)), B.Leap = B.Bounce;
        B.Sync(), B.Bound(), B.Look = B.Stamp = Version = ++Counter;
    }

    // ---------- Хеш-таблица контактов (открытая адресация) ----------
    static size_t Hash(uint64_t K) { return size_t(K * 0x9E3779B97F4A7C15ull >> 38); }
    size_t Find(uint64_t Key) const { size_t I = Hash(Key) & (Table.size() - 1); while (Table[I] && Table[I] >> 24 != Key) I = (I + 1) & (Table.size() - 1); return I; } // Ключ не бывает нулевым: A < B
    int Insert(uint64_t Key) {
        if ((Contacts.size() + 1) * 2 > Table.size()) {
            Table.assign(std::max<size_t>(64, Table.size() * 2), 0);
            for (size_t I = 0; I < Contacts.size(); ++I) if (Contacts[I].Key) Table[Find(Contacts[I].Key)] = Contacts[I].Key << 24 | I;
        }
        int Place = (int)Contacts.size();
        if (Holes.empty()) Contacts.emplace_back(); else Place = Holes.back(), Holes.pop_back();
        Table[Find(Key)] = Key << 24 | (uint64_t)Place;
        Manifold& M = Contacts[Place]; M = {}, M.Key = Key, M.A = int(Key >> 20), M.B = int(Key & (Capacity - 1)), M.Stamp = Turn;
        return Place;
    }
    void Erase(int Index) { // Место контакта не занимает никто другой, поэтому номера остальных не меняются
        size_t Mask = Table.size() - 1, Hole = Find(Contacts[Index].Key);
        for (size_t I = (Hole + 1) & Mask; Table[I]; I = (I + 1) & Mask) if (((I - Hash(Table[I] >> 24)) & Mask) >= ((I - Hole) & Mask)) Table[Hole] = Table[I], Hole = I;
        Table[Hole] = 0; if (const Manifold& M = Contacts[Index]; M.Was) Events.push_back({M.A, M.B, false});
        Contacts[Index] = {}, Holes.push_back(Index);
    }

    struct Span { Vec3 Low; int Id; Vec3 High; float Core; Vec3 Move; float Pad; }; // Габариты в начале шага, радиус вписанного шара и сдвиг за шаг
    std::vector<Span> Spans; bool Swift = false; // Swift - есть быстрые тела
    Span Bounds(const Body& B, int I, float Dt) const {
        float Size = B.Set < 0 ? B.Radius : Sets[B.Set]->Radius, R = Slop * Unit + (B.Kind == Shape::Sphere && B.Set < 0 ? 0 : std::min(Length(B.Spin) * Size * Dt, Size * .5f)); Vec3 P{R, R, R};
        return {B.Low - P, I, B.High + P, B.Set < 0 ? B.InnerRadius() : 0, B.Velocity * Dt, 0};
    }
    void SortLive(bool Ready, float Dt) { // Живые тела по порядку вдоль оси, по которой они разбросаны сильнее
        if (!Dying.empty()) { // Контакты удалённых тел убираем одним проходом, и только потом их номера можно занимать снова
            for (size_t I = 0; I < Contacts.size(); ++I) if (Contacts[I].Key && Dead(Contacts[I])) Contacts[I].Was = false, Erase((int)I);
            Free.insert(Free.end(), Dying.begin(), Dying.end()), Dying.clear(), Stirred = true;
        }
        if (Stirred) { Pairs.clear(), Stirred = false; for (size_t I = 0; I < Contacts.size(); ++I) if (Contacts[I].Key && !Both(Contacts[I])) Pairs.push_back((int)I); }
        const int Count = (int)Live.size(), W = (Count + 15) & ~7; Spans.resize(W), Sweep.resize(W * 9);
        if (!Ready) for (int I = 0; I < Count; ++I) Spans[I] = Bounds(Bodies[Live[I]], Live[I], Dt);
        for (int I = Count; I < W; ++I) Spans[I] = {{1e30f, 1e30f, 1e30f}, 0, {}, 0, {}, 0};
        auto Edge = [&](const Span& S) { return (&S.Low.X)[Along] + std::min((&S.Move.X)[Along], 0.f); }; auto Sort = [&] { std::sort(Spans.begin(), Spans.begin() + Count, [&](auto& A, auto& B) { return Edge(A) < Edge(B); }); };
        if (!Ready || Turn % 16 == 0) {
            double Sum[3] = {}, Square[3] = {}; int Best = Along;
            for (int I = 0; I < Count; ++I) for (int K = 0; K < 3; ++K) { float V = (&Spans[I].Low.X)[K]; Sum[K] += V, Square[K] += V * V; }
            for (int K = 0; K < 3; ++K) Square[K] -= Sum[K] * Sum[K] / Count;
            for (int K = 0; K < 3; ++K) if (Square[K] > Square[Best] * (Best == Along ? 1.5 : 1)) Best = K;
            if (Best != Along) Along = Best, Sort();
        }
        for (int I = 1, Moves = 0; I < Count; ++I) if (Edge(Spans[I - 1]) > Edge(Spans[I])) { // Порядок почти не меняется, поэтому вставки идут за O(N)
            Span S = Spans[I]; int J = I; for (; J && Edge(Spans[J - 1]) > Edge(S); --J, ++Moves) Spans[J] = Spans[J - 1];
            Spans[J] = S;
            if (Moves > Count * 8) { Sort(); break; } // Много новичков
        }
        float Fast = 0; for (int I = 0; I < Count; ++I) Live[I] = Spans[I].Id, Slot[Live[I]] = I + 1, Fast = std::max(Fast, Dot(Spans[I].Move, Spans[I].Move));
        Swift = Fast > .01f * Unit * Unit;
        for (int I = 0, Side = (Along + 1) % 3, Other = (Along + 2) % 3; I < W; I += Lanes) { // Габариты с учётом сдвига за шаг и сами сдвиги по осям
            Wf R[8]; float M[3][8]; for (int K = 0; K < 8; ++K) { const Span& S = Spans[I + K]; R[K] = Wf::Load(&S.Low.X), M[0][K] = S.Move.X, M[1][K] = S.Move.Y, M[2][K] = S.Move.Z; }
            Transpose(R); int K = 0; for (int Axis : {Along, Side, Other}) { Wf D = Wf::Load(M[Axis]); (R[Axis] + Min(D, 0.f)).Store(&Sweep[K++ * W + I]), (R[Axis + 4] + Max(D, 0.f)).Store(&Sweep[K++ * W + I]), D.Store(&Sweep[(6 + K / 2 - 1) * W + I]); }
        }
        if (!Ground.Empty()) { Ground.Rest(); for (int I = 0; I < Count; ++I) { const Span& S = Spans[I]; Ground.Warm(Min(S.Low, S.Low + S.Move), Max(S.High, S.High + S.Move)); } }
        Past.swap(Pairs), Pairs.clear(), Before = (int)Past.size(), Heaps = (Count + 63) / 64;
        if (int Need = std::max(Heaps, (Before + 511) / 512); (int)Baskets.size() < Need) Baskets.resize(Need);
    }
    static bool Meets(const Span& S, Vec3 Move, Vec3 Low, Vec3 High) { // Заденет ли коробка S, сдвигаясь на Move, коробку Low..High
        float In = 0, Out = 1; const float *A = &S.Low.X, *B = &S.High.X, *M = &Move.X, *L = &Low.X, *H = &High.X;
        for (int K = 0; K < 3; ++K) {
            if (std::fabs(M[K]) < 1e-6f) { if (A[K] > H[K] || B[K] < L[K]) return false; continue; }
            float T = 1 / M[K], X = (L[K] - B[K]) * T, Y = (H[K] - A[K]) * T; In = std::max(In, std::min(X, Y)), Out = std::min(Out, std::max(X, Y)); if (In > Out) return false;
        }
        return true;
    }
    void Found(int A, int B, Heap& H) { // Пара частей, которым может понадобиться точная проверка
        const Body &X = Bodies[A], &Y = Bodies[B]; if (!(X.Collide && Y.Collide) && !X.Touch && !Y.Touch) return;
        if (!(Filter[X.Team & 31] >> (Y.Team & 31) & 1) || ((X.Fixed || X.Kinematic) && (Y.Fixed || Y.Kinematic) && !X.Touch && !Y.Touch)) return;
        Note((uint64_t)std::min(A, B) << 20 | (uint64_t)std::max(A, B), H);
    }
    void Note(uint64_t Key, Heap& H) {
        if (uint64_t At = Table.empty() ? 0 : Table[Find(Key)]) Contacts[At & 0xFFFFFF].Stamp = Turn, H.Pairs.push_back(int(At & 0xFFFFFF));
        else H.Missing.push_back(Key), H.Pairs.push_back(-1);
    }
    void Expand(int A, int B, float Margin, Heap& H) { // Хотя бы одна из двух - сборка: ищем близкие части в осях большей
        const Body *X = &Bodies[A], *Y = &Bodies[B]; auto Size = [&](const Body& Q) { return Q.Set < 0 ? 0 : Sets[Q.Set]->Parts.size(); };
        if (Size(*X) < Size(*Y)) std::swap(X, Y), std::swap(A, B);
        const Group& G = *Sets[X->Set];
        auto Part = [&](int Id, const Frame& L) { // Часть меньшей сборки, L - её место в осях корня Y
            const Body& P = Bodies[Id]; Mat3 R = (Y->Rotation * L.Rotation).ToMatrix(); Vec3 C = X->Basis.ToLocal(Y->Place + Y->Basis * L.Position - X->Place), Q = P.Size / 2 , E{Margin, Margin, Margin};
            for (Vec3 V : {R.A * Q.X, R.B * Q.Y, R.C * Q.Z}) V = X->Basis.ToLocal(V), E += Vec3{std::fabs(V.X), std::fabs(V.Y), std::fabs(V.Z)};
            G.Box.Touch(C - E, C + E, [&](int K) { Found(G.Parts[K], Id, H); });
        };
        if (Y->Set < 0) return Part(B, {});
        const Group& O = *Sets[Y->Set]; Vec3 M{Margin, Margin, Margin}; auto [Low, High] = Enclose(*Y, X->Low - M, X->High + M); // Только те части меньшей, что достают до габаритов большей
        O.Box.Touch(Low, High, [&](int K) { Part(O.Parts[K], O.Local[K]); });
    }
    Single void FindPairs(int Index) { // Живые с живыми - sweep and prune, 8 пар за проверку. Живые с неподвижными - по дереву
        Heap& H = Baskets[Index]; H.Pairs.clear(), H.Missing.clear(), H.Soils.clear(), H.Runs.clear();
        const int Count = (int)Live.size(), W = (Count + 15) & ~7; const float *Lx = &Sweep[0], *Hx = Lx + W, *Ly = Hx + W, *Hy = Ly + W, *Lz = Hy + W, *Hz = Lz + W, *Mx = Hz + W, *My = Mx + W, *Mz = My + W;
        for (int I = Index * 64; I < std::min(Count, Index * 64 + 64); ++I) {
            const Span& S = Spans[I]; const int A = S.Id; const Body& X = Bodies[A];
            if (X.Set < 0 && !X.Collide && !X.Touch) continue; // Призрак: ни с кем не взаимодействует
            Wf Ax = Lx[I], Bx = Hx[I], By = Hy[I], Ay = Ly[I], Bz = Hz[I], Az = Lz[I]; int Deep = 0, Total = 0, Begin = (int)H.Pairs.size(); bool Joint = X.Set >= 0;
            for (int J = I + 1; J < Count && Lx[J] <= Hx[I]; J += Lanes) {
                Wf Xl = Wf::Load(Lx + J), Xh = Wf::Load(Hx + J), Yl = Wf::Load(Ly + J), Yh = Wf::Load(Hy + J), Zl = Wf::Load(Lz + J), Zh = Wf::Load(Hz + J);
                Wi In = (Xl <= Bx) & (Yl <= By) & (Yh >= Ay) & (Zl <= Bz) & (Zh >= Az);
                if (!Any(In)) continue;
                if (Swift) { // Важно только относительное движение: стая, летящая вместе, стоит столько же, сколько неподвижная
                    auto Axis = [&](Wf Al, Wf Ah, Wf Ma, Wf Bl, Wf Bh, Wf Mb) { Wf D = Ma - Mb; return ((Al - Min(Ma, 0.f) + Min(D, 0.f)) <= (Bh - Max(Mb, 0.f))) & ((Ah - Max(Ma, 0.f) + Max(D, 0.f)) >= (Bl - Min(Mb, 0.f))); };
                    In = In & Axis(Ax, Bx, Mx[I], Xl, Xh, Wf::Load(Mx + J)) & Axis(Ay, By, My[I], Yl, Yh, Wf::Load(My + J)) & Axis(Az, Bz, Mz[I], Zl, Zh, Wf::Load(Mz + J));
                }
                for (int Hit = Bits(In); Hit; Hit &= Hit - 1) {
                    const Span& T = Spans[J + std::countr_zero((unsigned)Hit)]; const Body& Y = Bodies[T.Id]; ++Total;
                    if (X.Set < 0 && Y.Set < 0) { Deep += Crowded(X.Place - Y.Place, (S.Core + T.Core) * 1.3f), Found(A, T.Id, H); continue; }
                    Joint = true, Expand(A, T.Id, Slop * Unit * 2 + Length(S.Move - T.Move), H);
                }
                if (Deep > 1 && Total >= 8) break; // Тело в гуще вложенных друг в друга: чтобы разойтись, хватит восьми соседей, иначе пар было бы N * N
            }
            Vec3 Low = Min(S.Low, S.Low + S.Move), High = Max(S.High, S.High + S.Move); bool Far = Dot(S.Move, S.Move) > .25f * Unit * Unit;
            Still.Touch(Low, High, [&](int B) {
                const Body& Y = Bodies[B]; if (Far && !Meets(S, S.Move, Y.Low, Y.High)) return;
                if (X.Set < 0 && Y.Set < 0) Found(A, B, H); else Expand(A, B, Slop * Unit * 2 + Length(S.Move), H);
            });
            auto Finish = [&] { if (int N = (int)H.Pairs.size() - Begin; N > (Joint ? 1 : 3)) H.Runs.push_back({Begin, Begin + N}); };
            if (Ground.Empty() || !Ground.Near(Low, High)) { Finish(); continue; }
            auto Land = [&](int Id, const Mat3& R, Vec3 Place) {
                const Body& P = Bodies[Id]; if (!P.Collide || (P.Kinematic && !P.Touch)) return;
                Soil Out[3]; int N = Ground.Press(P.Kind == Shape::Sphere ? nullptr : P.Form.get(), P.Radius, R, Place, S.Move, Slop * Unit * 4 + Length(S.Move), Out);
                for (int K = 0; K < N; ++K) H.Soils.push_back({(int)H.Pairs.size(), Out[K]}), Note(uint64_t((int)Out[K].Kind * 3 + K) << 20 | (uint64_t)Id, H);
            };
            if (X.Set < 0) { Land(A, X.Basis, X.Place), Finish(); continue; }
            const Group& G = *Sets[X.Set]; bool Many = G.Parts.size() > 1;
            for (size_t K = 0; K < G.Parts.size(); ++K) { Vec3 C = X.Place + X.Basis * G.Local[K].Position; float R = Bodies[G.Parts[K]].Radius; Vec3 E{R, R, R}; if (!Many || Ground.Near(Min(C - E, C - E + S.Move), Max(C + E, C + E + S.Move))) Land(G.Parts[K], (X.Rotation * G.Local[K].Rotation).ToMatrix(), C); }
            Finish();
        }
    }
    static bool Crowded(Vec3 D, float Core) { return Dot(D, D) < .36f * Core * Core; } // Центры ближе 60% суммы вписанных радиусов: тела сильно вложены
    void FindGone(int Index) { // Разошедшиеся пары удалим, спящие оставим
        auto& Gone = Baskets[Index].Gone; Gone.clear();
        for (int I = Index * 512; I < std::min(Before, Index * 512 + 512); ++I) if (const Manifold& M = Contacts[Past[I]]; M.Key && M.Stamp != Turn && !Both(M)) Gone.push_back(Past[I]);
    }
    void MergePairs() {
        for (int H = 0; H < (Before + 511) / 512; ++H) for (int I : Baskets[H].Gone) Erase(I);
        for (int H = 0; H < Heaps; ++H) {
            Heap& B = Baskets[H]; size_t K = 0, First = Pairs.size(); B.First = (int)First; for (int I : B.Pairs) Pairs.push_back(I < 0 ? Insert(B.Missing[K++]) : I);
            for (auto& [At, S] : B.Soils) Contacts[Pairs[First + At]].Ground = &S;
        }
        Met = (int)Pairs.size(), Links.resize(Met), Riders.clear();
        if (!Sets.empty()) for (int P : Pairs) for (int I : {Contacts[P].A, Contacts[P].B}) if (Body& B = Bodies[I]; B.Host != I && B.Posed != Bodies[B.Host].Stamp && B.Posed != ~0u) Riders.push_back(I), B.Posed = ~0u; // Каждую часть - один раз
    }

    Single void Combine(Heap& H) { // Касания одной пары сборок с близкими нормалями сводим в одну площадку. Всё закреплённое и рельеф - одно неподвижное тело
        H.Bundles.clear(); struct Set { int Other, Size; Vec3 N; }; std::vector<Set> Sorts; std::vector<std::pair<int, int>> Members; struct Spot { Vec3 Pa, Pb; float Gap; Contact* C; Manifold* M; }; std::vector<Spot> Spots;
        for (auto [From, To] : H.Runs) {
            Sorts.clear(), Members.clear();
            for (int K = H.First + From; K < H.First + To; ++K) {
                const Link& L = Links[K]; if (L.Count <= 0) continue;
                const Manifold& M = Contacts[L.Place]; const Body &A = Bodies[M.A], &B = Bodies[M.B]; if (M.Deep || (A.Fixed && !(A.Velocity == Vec3{})) || (B.Fixed && !(B.Velocity == Vec3{}))) continue; // Транспортёры решаются отдельно
                int X = A.Fixed ? 0 : L.A, Y = B.Fixed ? 0 : L.B; Vec3 N = B.Basis * M.N; if (X > Y) std::swap(X, Y), N = -N;
                int At = 0; while (At < (int)Sorts.size() && !(Sorts[At].Other == X + Y && Dot(Sorts[At].N, N) > .985f * Length(Sorts[At].N))) ++At;
                if (At == (int)Sorts.size()) Sorts.push_back({X + Y, 0, {}});
                Sorts[At].N += N, ++Sorts[At].Size, Members.push_back({At, K});
            }
            for (int At = 0; At < (int)Sorts.size(); ++At) if (Sorts[At].Size > 1) {
                Spots.clear(); int Ia = 0, Ib = 0; Vec3 N = Normalize(Sorts[At].N); float Grip = 0, Leap = 0, Best = 0; Manifold* Lead = nullptr;
                for (auto [Which, K] : Members) if (Which == At) {
                    Link& L = Links[K]; Manifold& M = Contacts[L.Place]; const Body &A = Bodies[M.A], &B = Bodies[M.B]; Ia = A.Fixed ? 0 : L.A, Ib = B.Fixed ? 0 : L.B; bool Flip = Ia > Ib; if (Flip) std::swap(Ia, Ib);
                    for (int I = 0; I < M.Count; ++I) { Vec3 P = A.Place + A.Basis * M.C[I].La, Q = B.Place + B.Basis * M.C[I].Lb; if (Flip) std::swap(P, Q); Spots.push_back({P, Q, M.C[I].Gap + Dot(N, Q - P), &M.C[I], &M}); }
                    if (float F = std::fabs(M.Pt) + std::fabs(M.Pu) + std::fabs(M.Pw); !Lead || F > Best) Lead = &M, Best = F;
                    L.Count = int16_t(-L.Count); // Дальше эта связь нужна только для групп сна
                }
                int Size = (int)Spots.size(), Pick[4], Count = 0; Bundle& U = H.Bundles.emplace_back(); // Крайние точки. Прошлый выбор немного предпочитаем, чтобы импульсы не терялись
                auto Choose = [&](auto Score, float Floor) { int Best = -1; float Top = Floor; for (int I = 0; I < Size; ++I) if (float V = Score(Spots[I].Pb) * (Spots[I].C->Pn > 0 ? 1.1f : 1) - std::max(Spots[I].Gap, 0.f) * 4; V > Top) Top = V, Best = I; if (Best >= 0) Pick[Count++] = Best; };
                int First = 0; for (int I = 1; I < Size; ++I) if (Spots[I].Gap - (Spots[I].C->Pn > 0 ? Slop * Unit * .5f : 0) < Spots[First].Gap - (Spots[First].C->Pn > 0 ? Slop * Unit * .5f : 0)) First = I;
                Pick[Count++] = First; Vec3 O = Spots[First].Pb;
                Choose([&](Vec3 P) { P -= O; return Length(P - N * Dot(P, N)); }, .01f * Unit);
                if (Count > 1) { Vec3 S = Normalize(Cross(Spots[Pick[1]].Pb - O, N)); Choose([&](Vec3 P) { return Dot(P - O, S); }, .01f * Unit), Choose([&](Vec3 P) { return -Dot(P - O, S); }, .01f * Unit); }
                const Body &A = Bodies[Ia], &B = Bodies[Ib]; U.M = {}, U.M.A = Ia, U.M.B = Ib, U.M.N = B.Basis.ToLocal(N), U.M.Pt = Lead->Pt, U.M.Pu = Lead->Pu, U.M.Pw = Lead->Pw, U.M.Count = Count, U.Lead = Lead, U.A = A, U.B = B;
                for (int I = 0; I < Count; ++I) { Spot& P = Spots[Pick[I]]; U.From[I] = P.C, U.M.C[I] = {A.Basis.ToLocal(P.Pa - A.Place), B.Basis.ToLocal(P.Pb - B.Place), P.C->Gap, P.C->Pn}, Grip += Bodies[P.M->A].Grip * Bodies[P.M->B].Grip / Count, Leap = std::max({Leap, Bodies[P.M->A].Leap, Bodies[P.M->B].Leap}); }
                for (Spot& P : Spots) P.C->Pn = 0, P.M->Pt = P.M->Pu = P.M->Pw = 0;
                U.A.Grip = 1, U.B.Grip = Grip, U.A.Leap = U.B.Leap = Leap;
            }
        }
    }

    int Root(int I) { while (Parent[I] != I) I = Parent[I] = Parent[Parent[I]]; return I; }
    void BuildIslands() { // Касающиеся тела засыпают и просыпаются вместе. Группы нужны, только когда кому-то пора спать
        const bool Tired = Weary.exchange(0) > 0 && Sleeping; const int Known = (int)Live.size(); std::vector<int>& Border = Work[0]; Border.clear();
        if (Tired) Parent.resize(Known + 1), Calm.assign(Known + 1, 1e9f), std::iota(Parent.begin(), Parent.end(), 0); // Тела нумеруем местом в Live: соседи лежат рядом
        for (int I = 0; I < Met; ++I) if (Links[I].Event) Events.push_back({Contacts[Links[I].Place].A, Contacts[Links[I].Place].B, Links[I].Event > 0});
        if (Held.size() < Bodies.size()) Held.resize(Bodies.size());
        for (int I = 0; I < Met; ++I) if (const Link& L = Links[I]; L.Count) {
            int A = Slot[L.A], B = Slot[L.B]; Held[L.A] = Held[L.B] = Turn;
            if (!A || !B) { if ((A || B) && Bodies[A ? L.B : L.A].Asleep) Border.push_back(I); }
            else if (Tired) if (int R = Root(A), Q = Root(B); R != Q) Parent[R] = Q;
        }
        if (Tired) for (int I = 1; I <= Known; ++I) { float& T = Calm[Root(I)]; T = std::min(T, Bodies[Live[I - 1]].Timer); }
        auto Quiet = [&](int Place) { return Tired && Calm[Root(Place)] > .5f; };
        for (int I : Border) { const Link& L = Links[I]; int A = Slot[L.A] ? L.A : L.B, S = L.A + L.B - A; if (Bodies[S].Asleep && !Quiet(Slot[A])) Rouse(S); } // Неспокойный сосед будит всё кольцо
        if (Tired) {
            std::vector<int>& Sleepy = Work[1]; Sleepy.clear();
            for (int K = 0; K < Known; ++K) if (Quiet(K + 1)) Sleepy.push_back(K);
            for (int K : Sleepy) if (int I = Live[K], R = Live[Root(K + 1) - 1]; I != R) std::swap(Next[I], Next[R]); // Связываем группу в кольцо
            for (int K : Sleepy) { Body& B = Bodies[Live[K]]; B.Velocity = B.Spin = {}, B.Asleep = true, Enlist(Live[K]), Live[K] = -1; }
            if (!Sleepy.empty()) std::erase(Live, -1);
        }
        if (Stirred) { Stirred = false; for (size_t I = 0; I < Contacts.size(); ++I) if (Manifold& M = Contacts[I]; M.Key && M.Stamp != Turn && !Both(M)) M.Stamp = Turn, Pairs.push_back((int)I), Links.push_back({(int)I, Bodies[M.A].Host, Bodies[M.B].Host, int16_t(M.Sensor ? 0 : M.Count), 0}), Follow(M.A), Follow(M.B); }
        for (size_t I = 0; I < Live.size(); ++I) Slot[Live[I]] = (int)I + 1;
    }

    // ---------- Решатель: мягкие контакты и подшаги (TGS Soft), 8 пар тел за раз ----------
    struct Block { // Трение считается одно на площадку, в её центре: сдвиг по двум осям и кручение
        int A[8], B[8]; Wv N, T, U; Wf Friction, Ia[6], Ib[6]; Wv Ca, Cb; Wf Pt, Pu, Pw, Mtt, Mtu, Muu, Mw;
        struct Spot { Wv Na, Nb; Wf Gap, Pn, Mn, Arm; } P[4]; // Na, Nb - плечи Ra x N и Rb x N, Arm - расстояние до центра площадки
        Wf Bounce, Speed[4], Peak[4]; Wv Flow; Wf Low, Out; Manifold* M[8]; int Count; bool Bouncy, Belt, Crowd; // Flow - скорость поверхности неподвижного тела, Low - наименьший допустимый импульс: вложенные тела ещё и придерживают друг друга, чтобы не разлететься. Out - предел скорости выталкивания
    };
    struct Nudge { int A[8], B[8]; Wv J, Wa, Wb; }; // Готовый толчок от прошлых импульсов: в начале подшага читаем только его, а не весь блок
    struct Pack { Wv V; Wf M; Wv W; Wf Rest; }; // 8 тел: скорость, обратная масса, вращение
    static_assert(sizeof(Pack) == 8 * sizeof(Wf));
    struct Batch { int From, Size, Place; }; // Какие пары войдут в блок и где он в пространстве
    std::vector<Bundle*> Joints; std::vector<Block> Blocks; std::vector<Nudge> Nudges; std::vector<Batch> Plan; std::vector<int> Colors; // Colors - начало каждого цвета в Plan
    std::vector<Wf> Motion, Shift, Force, Damp;         // Строка на тело: X Y Z M | X Y Z 0
    std::vector<int> Work[4]; std::vector<uint64_t> Used; std::vector<char> Busy0;

    static Inline Wv Spin3(const Wf* I, Wv V) { return {I[0] * V.X + I[1] * V.Y + I[2] * V.Z, I[1] * V.X + I[3] * V.Y + I[4] * V.Z, I[2] * V.X + I[4] * V.Y + I[5] * V.Z}; }
    static Inline Pack Collect(const std::vector<Wf>& Rows, const int* At) { Pack P; Wf* R = (Wf*)&P; for (int I = 0; I < 8; ++I) R[I] = Rows[At[I]]; Transpose(R); return P; }
    static Inline void Spread(std::vector<Wf>& Rows, const int* At, Pack P) { Wf* R = (Wf*)&P; Transpose(R); for (int I = 0; I < 8; ++I) if (At[I]) Rows[At[I]] = R[I]; }
    static Inline void Lay(const float* const* P, Wf* R) { for (int L = 0; L < 8; ++L) R[L] = Wf::Load(P[L]); Transpose(R); }

    void BuildBlocks() { // Раскраска графа: внутри цвета каждое тело встречается один раз, поэтому пары независимы
        std::vector<int>&List = Work[0], &Key = Work[1], &Sorted = Work[2], &Start = Work[3];
        Used.assign(Live.size() + 1, 0), Busy0.assign(Live.size() + 1, 0), Start.assign(65 * 4 + 1, 0), List.clear(), Key.clear(), Plan.clear(), Joints.clear(), Colors.assign(1, 0);
        for (int H = 0; H < Heaps; ++H) for (Bundle& U : Baskets[H].Bundles) Joints.push_back(&U), Links.push_back({-(int)Joints.size(), U.M.A, U.M.B, (int16_t)U.M.Count, 0});
        for (const Link& L : Links) if (L.Count > 0 && !L.Idle) Busy0[Slot[L.A]] = Busy0[Slot[L.B]] = 1; // Стая, которой никто не мешает, решателю не нужна: на всех действует одна и та же сила
        for (size_t I = 0; I < Links.size(); ++I) if (const Link& L = Links[I]; L.Count > 0) {
            int A = Slot[L.A], B = Slot[L.B]; if (!(A | B) || (L.Idle && !Busy0[A] && !Busy0[B])) continue;
            uint64_t Busy = (A ? Used[A] : 0) | (B ? Used[B] : 0); int C = std::countr_one(Busy);
            if (C < 64) Used[A] |= 1ull << C, Used[B] |= 1ull << C;
            List.push_back((int)I), Key.push_back(C * 4 + 4 - L.Count), ++Start[Key.back() + 1]; // Внутри цвета собираем вместе пары с равным числом точек
        }
        Sorted.resize(List.size());
        for (int K = 0; K < 65 * 4; ++K) Start[K + 1] += Start[K];
        for (size_t I = 0; I < List.size(); ++I) Sorted[Start[Key[I]]++] = List[I]; // Теперь Start[K] - конец корзины K
        for (int C = 0, I = 0; C < 65; ++C) {
            int End = Start[C * 4 + 3], Wide = C < 64 ? Lanes : 1; // Цвет 64 - переполнение, там по одной паре на блок
            if (I == End) continue;
            for (; I < End; I += Wide) { const Link& L = Links[Sorted[I]]; Plan.push_back({I, std::min(Wide, End - I), std::max(Slot[L.A], Slot[L.B])}); }
            I = End;
            if (C < 64) std::sort(Plan.begin() + Colors.back(), Plan.end(), [](auto& A, auto& B) { return A.Place < B.Place; }); // Каждый поток в любом цвете работает со своим краем сцены: тела не кочуют между кэшами ядер
            Colors.push_back((int)Plan.size());
        }
        Blocks.resize(Plan.size()), Nudges.resize(Plan.size()), Movers = (int)Live.size() + 1, Bouncy = 0; { const int N = (int)Plan.size(), Was = Steps; auto Few = [&](int Most, int S) { return N < (Was >= S ? Most * 5 / 4 : Most); }; Steps = Length(GravityForce) < 20 * Unit ? SubSteps : Few(400, SubSteps * 2) ? SubSteps * 2 : Few(1200, SubSteps * 3 / 2) ? SubSteps * 3 / 2 : SubSteps, Carry = float(Was) / Steps; } // Импульсы копятся за подшаг, поэтому при смене их числа пересчитываются
        Globes.resize(size_t((Movers + 6) & ~7) * 4);
        if ((int)Motion.size() < Movers) for (auto* V : {&Motion, &Shift, &Force, &Damp}) V->resize(Movers);
        if ((int)Spans.size() < Movers) Spans.resize(Movers);
        Motion[0] = Shift[0] = Force[0] = 0.f, Damp[0] = 1.f;
    }
    Single void Prepare(int Index) {
        static const float Nil[32] = {}; static_assert(sizeof(Card) == 96 && sizeof(Contact) == 32);
        Block& K = Blocks[Index]; const Batch& Q = Plan[Index]; const float *Pa[8], *Pb[8], *Pm[8]; int Sizes[8] = {}; Wf Ra[24], Rb[24], Rm[8]; float Flow[3][8] = {}, Low[8] = {}; K.Count = 0, K.Belt = K.Crowd = false;
        for (int L = 0; L < 8; ++L) {
            int At = L < Q.Size ? Links[Work[2][Q.From + L]].Place : 0; Bundle* U = At < 0 ? Joints[-1 - At] : nullptr; Manifold* M = K.M[L] = L >= Q.Size ? nullptr : U ? &U->M : &Contacts[At];
            if (!M) { Pa[L] = Pb[L] = Pm[L] = Nil, K.A[L] = K.B[L] = 0; continue; }
            const Body &X = Bodies[M->A], &Y = Bodies[M->B]; Pa[L] = (const float*)(U ? &U->A : static_cast<const Card*>(&X)), Pb[L] = (const float*)(U ? &U->B : static_cast<const Card*>(&Y)), Low[L] = M->Deep ? -1e30f : 0, K.Crowd |= M->Deep, Pm[L] = &M->N.X, K.A[L] = Slot[X.Host], K.B[L] = Slot[Y.Host], K.Count = std::max(K.Count, Sizes[L] = M->Count);
            if (Vec3 F = (X.Fixed ? -X.Velocity : Vec3{}) + (Y.Fixed ? Y.Velocity : Vec3{}); !(F == Vec3{})) Flow[0][L] = F.X, Flow[1][L] = F.Y, Flow[2][L] = F.Z, K.Belt = true;
        }
        for (int I = 0; I < 24; I += 8) { Lay(Pa, Ra + I), Lay(Pb, Rb + I); for (int L = 0; L < 8; ++L) Pa[L] += L < Q.Size ? 8 : 0, Pb[L] += L < Q.Size ? 8 : 0; }
        Lay(Pm, Rm); auto Spun = [](const Wf* R, Wv V) { return Wv{R[0] * V.X + R[3] * V.Y + R[6] * V.Z, R[1] * V.X + R[4] * V.Y + R[7] * V.Z, R[2] * V.X + R[5] * V.Y + R[8] * V.Z}; };
        for (int I = 0; I < 6; ++I) K.Ia[I] = Ra[9 + I], K.Ib[I] = Rb[9 + I];
        Wv N = K.N = Spun(Rb, {Rm[0], Rm[1], Rm[2]}), Near = Wv{Rb[18], Rb[19], Rb[20]} - Wv{Ra[18], Ra[19], Ra[20]}, ArmA{Ra[21], Ra[22], Ra[23]}, ArmB{Rb[21], Rb[22], Rb[23]}; Wi Flat = Max(N.X, -N.X) > Wf(.57f);
        Wv T = Select(Flat, Wv{N.Y, -N.X, 0.f}, Wv{0.f, N.Z, -N.Y}); T = K.T = T * QuickInv(Max(Dot(T, T), 1e-12f)), K.U = Cross(N, T); // Тот же выбор касательной, что в Perpendicular
        K.Flow = Wv::Load(Flow[0], 8), K.Low = Wf::Load(Low), K.Friction = Ra[15] * Rb[15], K.Bounce = Max(Ra[16], Rb[16]), K.Pt = Rm[3] * Wf(Carry), K.Pu = Rm[4] * Wf(Carry), K.Pw = Rm[5] * Wf(Carry), K.Bouncy = Any(K.Bounce > Wf(0.f));
        Wf Both = Ra[17] + Rb[17]; K.Out = Select(Min(Ra[17], Rb[17]) > Wf(0.f), -Recovery * Unit, -3 * Recovery * Unit); // Стены и пол выталкивают сильнее, чем тела друг друга
        Wv Sa[4], Sb[4]; K.Ca = K.Cb = Vec3{};
        for (int I = 0; I < K.Count; ++I) {
            for (int L = 0; L < 8; ++L) Pm[L] = I < Sizes[L] ? &K.M[L]->C[I].La.X : Nil;
            Lay(Pm, Rm); auto& C = K.P[I]; Wi Real = Wi::Load(Sizes) > Wi(I); Wv A = Spun(Ra, {Rm[0], Rm[1], Rm[2]}), B = Spun(Rb, {Rm[3], Rm[4], Rm[5]}); C.Gap = Rm[6] + Dot(N, Near + B - A);
            A = Sa[I] = Select(Real, A + ArmA, Wv{0.f, 0.f, 0.f}), B = Sb[I] = Select(Real, B + ArmB, Wv{0.f, 0.f, 0.f}); // Плечи считаем от центра масс сборки
            C.Na = Cross(A, N), C.Nb = Cross(B, N), C.Pn = Rm[7] * Wf(Carry), K.Ca = K.Ca + A, K.Cb = K.Cb + B;
            C.Mn = Select(Real, Wf(1.f) / Max(Both + Dot(Spin3(K.Ia, C.Na), C.Na) + Dot(Spin3(K.Ib, C.Nb), C.Nb), 1e-12f), 0.f); // Пустые дорожки получают нулевую массу
        }
        Wf Share = Wf(1.f) / Max(ToFloat(Wi::Load(Sizes)), 1.f); K.Ca = K.Ca * Share, K.Cb = K.Cb * Share;
        Wf Load = 0.f, Arm = 0.f;
        for (int I = 0; I < K.Count; ++I) { auto& C = K.P[I]; Wv D = Sb[I] - K.Cb; C.Arm = Select(Wi::Load(Sizes) > Wi(I), Sqrt(Dot(D, D)), 0.f), Load = Load + C.Pn, Arm = Arm + C.Pn * C.Arm; }
        Wf Limit = K.Friction * Load, Old = Sqrt(K.Pt * K.Pt + K.Pu * K.Pu), Fit = Select(Old > Limit, Limit / Max(Old, 1e-12f), 1.f); // Точки могли смениться: прошлое трение не должно превышать того, что допускает нынешний прижим
        K.Pt = K.Pt * Fit, K.Pu = K.Pu * Fit, K.Pw = Min(Max(K.Pw, K.Friction * Arm * Wf(-1.f)), K.Friction * Arm);
        Wv At = Cross(K.Ca, K.T), Au = Cross(K.Ca, K.U), Bt = Cross(K.Cb, K.T), Bu = Cross(K.Cb, K.U), It = Spin3(K.Ia, At), Jt = Spin3(K.Ib, Bt);
        Wf Tt = Both + Dot(It, At) + Dot(Jt, Bt), Uu = Both + Dot(Spin3(K.Ia, Au), Au) + Dot(Spin3(K.Ib, Bu), Bu), Tu = Dot(It, Au) + Dot(Jt, Bu), Det = Select(Both > Wf(0.f), Wf(1.f) / Max(Tt * Uu - Tu * Tu, 1e-20f), 0.f);
        K.Mtt = Uu * Det, K.Muu = Tt * Det, K.Mtu = Tu * Det * Wf(-1.f), K.Mw = Select(Both > Wf(0.f), Wf(1.f) / Max(Dot(N, Spin3(K.Ia, N) + Spin3(K.Ib, N)), 1e-12f), 0.f);
        if (K.Bouncy) { Pack A = Collect(Motion, K.A), B = Collect(Motion, K.B); for (int I = 0; I < K.Count; ++I) K.Speed[I] = Close(K, K.P[I], A, B) + Dot(K.N, K.Flow), K.Peak[I] = 0.f; }
        Nudge& J = Nudges[Index]; std::copy_n(K.A, 8, J.A), std::copy_n(K.B, 8, J.B), Remember(K, J);
    }
    static Inline Wf Close(const Block& K, const Block::Spot& C, const Pack& A, const Pack& B) { return Dot(K.N, B.V - A.V) + Dot(C.Nb, B.W) - Dot(C.Na, A.W); } // Скорость расхождения в точке
    static Inline void Hit(const Block& K, const Block::Spot& C, Pack& A, Pack& B, Wf P) { Wv J = K.N * P; A.V = A.V - J * A.M, B.V = B.V + J * B.M, A.W = A.W - Spin3(K.Ia, C.Na * P), B.W = B.W + Spin3(K.Ib, C.Nb * P); }
    Single static void Remember(const Block& K, Nudge& Q) {
        Wv F = K.T * K.Pt + K.U * K.Pu, A = Cross(K.Ca, F) + K.N * K.Pw, B = Cross(K.Cb, F) + K.N * K.Pw; Wf Load = 0.f;
        for (int I = 0; I < K.Count; ++I) { const auto& C = K.P[I]; Load = Load + C.Pn, A = A + C.Na * C.Pn, B = B + C.Nb * C.Pn; }
        Q.J = F + K.N * Load, Q.Wa = Spin3(K.Ia, A), Q.Wb = Spin3(K.Ib, B);
    }
    Single void WarmStart(const Nudge& Q) { // Прошлые импульсы - отдельным проходом до решения, иначе стопки проседают
        Pack A = Collect(Motion, Q.A), B = Collect(Motion, Q.B);
        A.V = A.V - Q.J * A.M, B.V = B.V + Q.J * B.M, A.W = A.W - Q.Wa, B.W = B.W + Q.Wb, Spread(Motion, Q.A, A), Spread(Motion, Q.B, B);
    }
    template <bool Bias, bool Crowd = false> Single void Iterate(Block& K, float H, float Rate, float SoftMass, float SoftImpulse) {
        Pack A = Collect(Motion, K.A), B = Collect(Motion, K.B), Da = Collect(Shift, K.A), Db = Collect(Shift, K.B); Wf Load = 0.f, Arm = 0.f, Slide = K.Belt ? Dot(K.N, K.Flow) : Wf(0.f);
        for (int I = 0; I < K.Count; ++I) {
            auto& C = K.P[I]; Wf Gap = C.Gap + Close(K, C, Da, Db), Push = Select(Gap > Wf(0.f), Gap * Wf(1 / H), Bias ? Max(Gap * Wf(Rate), K.Out) : Wf(0.f)) + Slide; Wi Soft = Bias ? Gap <= Wf(0.f) : Wi(0);
            if constexpr (Crowd) { // Сильно вложенные раздвигаем прямо в пространстве, а их скорости только уравниваем: энергия не появляется, взрыва нет
                Wi Deep = K.Low < Wf(0.f); Push = Select(Deep, 0.f, Push), Soft = Select(Deep, Wi(0), Soft);
                if (Bias) { Wf D = Select(Deep, Min(Max(Gap * Wf(-Rate), 0.f), 2.f * Unit) * Wf(H), 0.f) / Max(A.M + B.M, 1e-12f); Da.V = Da.V - K.N * (D * A.M), Db.V = Db.V + K.N * (D * B.M); }
            }
            Wf P = Max(C.Pn - C.Mn * Select(Soft, SoftMass, 1.f) * (Close(K, C, A, B) + Push) - Select(Soft, SoftImpulse, 0.f) * C.Pn, Crowd ? K.Low : Wf(0.f));
            Hit(K, C, A, B, P - C.Pn), C.Pn = P; if (Crowd) P = Max(P, 0.f); Load = Load + P, Arm = Arm + P * C.Arm;
            if (K.Bouncy) K.Peak[I] = Max(K.Peak[I], P);
        }
        if (K.Count > 1) { // Кручение вокруг нормали
            Wf Limit = K.Friction * Arm, W = Min(Max(K.Pw - K.Mw * Dot(K.N, B.W - A.W), -Limit), Limit); Wv J = K.N * (W - K.Pw);
            K.Pw = W, A.W = A.W - Spin3(K.Ia, J), B.W = B.W + Spin3(K.Ib, J);
        }
        Wv V = B.V + Cross(B.W, K.Cb) - A.V - Cross(A.W, K.Ca); if (K.Belt) V = V + K.Flow;
        Wf X = Dot(V, K.T), Y = Dot(V, K.U); // Сдвиг по конусу Кулона
        Wf T = K.Pt - K.Mtt * X - K.Mtu * Y, U = K.Pu - K.Mtu * X - K.Muu * Y, Limit = K.Friction * Load, L = Sqrt(T * T + U * U), S = Select(L > Limit, Limit / Max(L, 1e-12f), 1.f);
        Wv J = K.T * (T * S - K.Pt) + K.U * (U * S - K.Pu); K.Pt = T * S, K.Pu = U * S;
        A.V = A.V - J * A.M, B.V = B.V + J * B.M, A.W = A.W - Spin3(K.Ia, Cross(K.Ca, J)), B.W = B.W + Spin3(K.Ib, Cross(K.Cb, J));
        Spread(Motion, K.A, A), Spread(Motion, K.B, B); if (Crowd && Bias) Spread(Shift, K.A, Da), Spread(Shift, K.B, Db);
    }
    Single void Rebound(Block& K) {
        Pack A = Collect(Motion, K.A), B = Collect(Motion, K.B);
        for (int I = 0; I < K.Count; ++I) {
            auto& C = K.P[I]; Wi On = (K.Speed[I] < Wf(-.7f * Unit)) & (K.Peak[I] > Wf(0.f)) & (K.Bounce > Wf(0.f));
            Wf P = Select(On, Max(C.Pn - C.Mn * (Close(K, C, A, B) + K.Bounce * K.Speed[I]), 0.f), C.Pn);
            Hit(K, C, A, B, P - C.Pn), C.Pn = P;
        }
        Spread(Motion, K.A, A), Spread(Motion, K.B, B);
    }
    void Solve(Team::Member& Me, float Dt) {
        const float H = Dt / Steps, Omega = 6.2831853f * std::min(.25f / H, 30 * std::max(1.f, std::sqrt(Length(GravityForce) / (10 * Unit)))), A1 = 10 + H * Omega, A2 = H * Omega * A1, SoftImpulse = 1 / (1 + A2), SoftMass = A2 * SoftImpulse, Rate = Omega / A1;
        const int Total = (int)Blocks.size(); const float Scale[8] = {H, H, H, 0, H, H, H, 0}; const Wf Hs = Wf::Load(Scale);
        auto Bodily = [&](int Chunk, auto Do) { Me.Each(Movers, Chunk, [&](int From, int To) { for (int I = std::max(From, 1); I < To; ++I) Do(I); }); };
        auto Colored = [&](auto Do) { for (size_t C = 1; C < Colors.size(); ++C) { // Цвета по очереди, внутри цвета - параллельно (кроме цвета переполнения)
            int Base = Colors[C - 1], Size = Colors[C] - Base; bool Row = Plan[Base].Size == 1 && Size > 1;
            Me.Each(Size, Row ? Size : 4, [&](int From, int To) { for (int I = From; I < To; ++I) Do(Base + I); }, Row);
        } };
        Bodily(64, [&](int I) { Launch(I, H); });
        Me.Each(Total, 8, [&](int From, int To) { for (int I = From; I < To; ++I) if (Prepare(I); Blocks[I].Bouncy) Bouncy = 1; });
        for (int S = 0; S < Steps; ++S) {
            Bodily(256, [&](int I) { Motion[I] = (Motion[I] + Force[I]) * Damp[I]; });
            Colored([&](int I) { WarmStart(Nudges[I]); });
            Colored([&](int I) { Blocks[I].Crowd ? Iterate<true, true>(Blocks[I], H, Rate, SoftMass, SoftImpulse) : Iterate<true>(Blocks[I], H, Rate, SoftMass, SoftImpulse); });
            Bodily(256, [&](int I) { Shift[I] = Shift[I] + Motion[I] * Hs; });
            Colored([&](int I) { Blocks[I].Crowd ? Iterate<false, true>(Blocks[I], H, Rate, SoftMass, SoftImpulse) : Iterate<false>(Blocks[I], H, Rate, SoftMass, SoftImpulse); if (S + 1 < Steps) Remember(Blocks[I], Nudges[I]); });
        }
        if (Bouncy) Colored([&](int I) { if (Blocks[I].Bouncy) Rebound(Blocks[I]); });
        Me.Each(Total, 16, [&](int From, int To) {
            for (int N = From; N < To; ++N) {
                Block& B = Blocks[N]; float T[3][8], P[4][8]; B.Pt.Store(T[0]), B.Pu.Store(T[1]), B.Pw.Store(T[2]); for (int I = 0; I < B.Count; ++I) B.P[I].Pn.Store(P[I]);
                for (int L = 0; L < 8 && B.M[L]; ++L) { Manifold& M = *B.M[L]; M.Pt = T[0][L], M.Pu = T[1][L], M.Pw = T[2][L]; for (int I = 0; I < M.Count; ++I) M.C[I].Pn = P[I][L]; }
            }
        });
        Me.Each((int)Joints.size(), 32, [&](int From, int To) { for (int N = From; N < To; ++N) { Bundle& U = *Joints[N]; for (int I = 0; I < U.M.Count; ++I) U.From[I]->Pn = U.M.C[I].Pn; U.Lead->Pt = U.M.Pt, U.Lead->Pu = U.M.Pu, U.Lead->Pw = U.M.Pw; } }); // Импульсы - обратно частям
        Me.Each(Movers - 1, 32, [&](int From, int To) { int Still = 0; for (int I = From; I < To; ++I) Still += Land(I, Dt); if (Still) Weary += Still; });
    }
    Single void Launch(int I, float H) { // Тело - в строку решателя
        Body& B = Bodies[Live[I - 1]]; float D = 1 / (1 + H * (B.Kind == Shape::Sphere && B.Set < 0 ? .4f + .8f / (Length(B.Spin) + .1f) : .4f)); // Затухание вращения, у шаров ещё и трение качения
        const bool Free = B.InvMass > 0; Vec3 G = B.Gravity && Free ? GravityForce * H : Vec3{}, Turn; float Calm = 1, Drag = Ground.Empty() || !Free ? 1 : Float(B, H, G, Turn, Calm); D = Free ? D * Calm : 1; // Кинематическое тело летит само по себе
        const float R[3][8] = {{B.Velocity.X, B.Velocity.Y, B.Velocity.Z, B.InvMass, B.Spin.X, B.Spin.Y, B.Spin.Z, 0}, {G.X, G.Y, G.Z, 0, Turn.X, Turn.Y, Turn.Z, 0}, {Drag, Calm, Drag, 1, D, D, D, 1}};
        Motion[I] = Wf::Load(R[0]), Force[I] = Wf::Load(R[1]), Damp[I] = Wf::Load(R[2]), Shift[I] = 0.f;
    }
    Single int Land(int I, float Dt) { // Строка решателя - обратно в тело. Возвращает 1, если телу пора спать
        const int W = (Movers + 6) & ~7; Body& B = Bodies[Live[I]]; float R[2][8]; Motion[I + 1].Store(R[0]), Shift[I + 1].Store(R[1]);
        B.Velocity = {R[0][0], R[0][1], R[0][2]}, B.Spin = {R[0][4], R[0][5], R[0][6]};
        Vec3 C = B.Center() + Vec3{R[1][0], R[1][1], R[1][2]}; B.Rotation = B.Rotation.Turn({R[1][4], R[1][5], R[1][6]}), B.Position = C - B.Rotation.ToMatrix() * B.Mid, B.Sync(), Outline(B), B.Stamp = Version; // Вращается сборка вокруг центра масс
        B.Timer = Dot(B.Velocity, B.Velocity) < .003f * Unit * Unit && Dot(B.Spin, B.Spin) < .003f ? B.Timer + Dt : 0;
        float* G = &Globes[I]; G[0] = B.Place.X, G[W] = B.Place.Y, G[2 * W] = B.Place.Z, G[3 * W] = B.Set < 0 ? B.Radius : Sets[B.Set]->Radius;
        Spans[I] = Bounds(B, Live[I], Dt); return B.Timer > .5f; // Габариты для следующего шага, пока тело в кэше
    }

    float Float(Body& B, float H, Vec3& Push, Vec3& Turn, float& Calm) const { // Выталкивание и сопротивление воды. Возвращает множитель скорости за подшаг, Calm - то же для качки: она гаснет быстро, и плавающее тело может уснуть
        float Wet = 0, All = 0; Vec3 Up, Whirl, C = B.Center();
        auto Part = [&](const Body& P, const Mat3& R, Vec3 Place) {
            float V = Volume(P) / 8, Tall = std::max({P.Size.X, P.Size.Y, P.Size.Z}) / 4; All += V * 8; // 8 точек, каждая отвечает за свою часть объёма
            for (int I = 0; I < 8; ++I) { Vec3 At = Place + R * (P.Size * Vec3{I & 1 ? .25f : -.25f, I & 2 ? .25f : -.25f, I & 4 ? .25f : -.25f}); if (float D = Ground.Depth(At); D > -Tall) { float S = std::clamp(.5f + D / (2 * Tall), 0.f, 1.f) * V; Vec3 F = GravityForce * (-S * WaterDensity); Wet += S, Up += F, Whirl += Cross(At - C, F); } }
        };
        const Vec3 L = B.Low; Cell3 K = Terrain::ToChunk(Terrain::ToCell((L + B.High) / 2)); bool Near = false;
        for (int Dy = -1; Dy < 2 && !Near; ++Dy) if (const auto* Q = Ground.Find({K.X, K.Y + Dy, K.Z})) Near = Q->Wet;
        if (!Near) { B.Wet = false; return 1; }
        if (B.Set < 0) Part(B, B.Basis, B.Place); else for (size_t I = 0; I < Sets[B.Set]->Parts.size(); ++I) { const Frame& F = Sets[B.Set]->Local[I]; Part(Bodies[Sets[B.Set]->Parts[I]], (B.Rotation * F.Rotation).ToMatrix(), B.Place + B.Basis * F.Position); }
        B.Wet = Wet > 0; if (!B.Wet || !B.Gravity) return 1;
        Push += Up * (B.InvMass * H), Turn = B.InvInertia * Whirl * H, Calm = 1 / (1 + H * (1.5f + 1.2f * std::sqrt(Length(GravityForce) / std::max(B.High.Y - B.Low.Y, .1f * Unit))) * Wet / All); return 1 / (1 + H * 1.5f * Wet / All);
    }

    // ---------- Точные столкновения. Все расчёты идут в осях тела B, нормаль направлена от A к B ----------
    Single void Refresh(const Body& A, const Body& B, float Limit, Manifold& M) const {
        if (M.A < Reserved) return Settle(B, M);
        if (uint32_t Look = std::max(A.Look, B.Look); Look != M.Look) M.Look = Look, M.Posed = false, M.Axis = 0; // Форму или свойства меняли
        Vec3 Place = B.Basis.ToLocal(A.Place - B.Place), Move = Place - M.Place;
        Quat Qb{-B.Rotation.X, -B.Rotation.Y, -B.Rotation.Z, B.Rotation.W}, Q = Qb * A.Rotation;
        if (M.Posed && (M.Count || Limit <= M.Reach) && Dot(Move, Move) < 1e-6f * Unit * Unit && std::fabs(Q.X * M.Pose.X + Q.Y * M.Pose.Y + Q.Z * M.Pose.Z + Q.W * M.Pose.W) > .99996f) return; // Пара почти не сдвинулась: старые точки ещё верны
        Mat3 R{B.Basis.ToLocal(A.Basis.A), B.Basis.ToLocal(A.Basis.B), B.Basis.ToLocal(A.Basis.C)};
        if (!M.Count && M.Axis && Apart(*A.Form, *B.Form, R, Place, M.Axis, Limit)) return; // Прошлая ось всё ещё разделяет тела
        Contact Old[4]; int Known = M.Count; Vec3 Past = M.N, Keep = Known && !M.Deep ? Past : Vec3{}; // Keep - с какой стороны касались: тонкую стену нельзя продавить насквозь
        std::copy_n(M.C, 4, Old);
        M.Count = M.Axis = 0, M.Posed = true, M.Deep = false, M.Reach = Limit, M.Place = Place, M.Pose = Q;
        if (float Core = A.InnerRadius() + B.InnerRadius(); Crowded(Place, Core)) { // Сильно вложенные тела просто расталкиваем, как шары
            uint32_t H = uint32_t(M.A * 73856093u ^ M.B * 19349663u); float L = Length(Place); Vec3 D = L > 1e-4f * Core ? Place / -L : Normalize({(H & 255) / 128.f - 1, (H >> 8 & 255) / 128.f - .99f, (H >> 16 & 255) / 128.f - 1});
            M.N = D, M.Deep = true, AddPoint(M, R, Place, Place / 2, L - Core), M.C[0].Pn = 0; return;
        }
        Collide(A, B, R, Place, Limit, Keep, M);
        for (int I = 0; I < M.Count; ++I) { // Перенос импульсов с прошлого шага
            Contact* Best = nullptr; float Near = .0036f * Unit * Unit;
            for (int J = 0; J < Known; ++J) if (Vec3 D = Old[J].La - M.C[I].La; Dot(D, D) < Near) Near = Dot(D, D), Best = &Old[J];
            if (Best) M.C[I].Pn = Best->Pn, Best->La.X = 1e9f;
        }
        if (!Known || !M.Count || Dot(Past, M.N) < .97f) M.Pt = M.Pu = M.Pw = 0;
    }
    static void Settle(const Body& B, Manifold& M) { // Касание рельефа: точки уже найдены, остаётся перенести импульсы. Вершины тела узнаём по месту в его осях
        Contact Old[4]; int Known = M.Count; Vec3 Past = M.N; std::copy_n(M.C, 4, Old); M.Count = 0; if (!M.Ground) return;
        const Soil& S = *M.Ground; M.N = B.Basis.ToLocal(S.N), M.Count = S.Count;
        for (int I = 0; I < S.Count; ++I) {
            Vec3 P = B.Basis.ToLocal(S.Point[I] - B.Place); M.C[I] = {S.Point[I] - S.N * S.Gap[I], P, S.Gap[I], 0}; float Near = 1; int Best = -1;
            for (int J = 0; J < Known; ++J) if (Vec3 D = Old[J].Lb - P; Dot(D, D) < Near) Near = Dot(D, D), Best = J;
            if (Best >= 0) M.C[I].Pn = Old[Best].Pn, Old[Best].Lb.X = 1e9f;
            M.C[I].Gap = 0; // Зазор задан разницей точек: La лежит на поверхности
        }
        if (!Known || !M.Count || Dot(Past, M.N) < .97f) M.Pt = M.Pu = M.Pw = 0;
        M.Ground = nullptr;
    }
    static void AddPoint(Manifold& M, const Mat3& R, Vec3 Place, Vec3 P, float Gap) { M.C[M.Count++] = {R.ToLocal(P - Place), P, Gap}; }
    static float Nearest(const Geometry& G, Vec3 N) { // Наименьшая проекция вершин на N
        Wf Low = 1e30f; Wv D = N;
        for (int I = 0; I < G.Wp; I += Lanes) Low = Min(Low, Dot(D, Wv::Load(&G.P[I], G.Wp)));
        return Least(Low);
    }
    static bool Apart(const Geometry& A, const Geometry& B, const Mat3& R, Vec3 T, int Axis, float Limit) {
        if (Axis > 1000) { Vec3 N = B.Normal(Axis - 1001); return Nearest(A, R.ToLocal(N)) + Dot(N, T) - B.Offset(Axis - 1001) > Limit; }
        Vec3 N = R * A.Normal(Axis - 1);
        return Nearest(B, N) - Dot(N, T) - A.Offset(Axis - 1) > Limit;
    }
    void Collide(const Body& A, const Body& B, const Mat3& R, Vec3 Place, float Limit, Vec3 Keep, Manifold& M) const {
        bool Sa = A.Kind == Shape::Sphere, Sb = B.Kind == Shape::Sphere;
        if (!Sa && !Sb) return HullHull(*A.Form, *B.Form, R, Place, Limit, Keep, M);
        Vec3 N; float D;
        if (Sa && Sb) {
            D = Length(Place), N = D > 1e-6f ? Place * (-1 / D) : Vec3{0, 1, 0}, D -= A.Radius + B.Radius;
            if (D <= Limit) M.N = N, AddPoint(M, R, Place, -N * (B.Radius + D / 2), D);
        } else if (Sa) {
            D = PointHull(*B.Form, Place, A.Radius, -Keep, N) - A.Radius;
            if (D <= Limit) M.N = -N, AddPoint(M, R, Place, Place - N * (A.Radius + D / 2), D);
        } else {
            D = PointHull(*A.Form, R.ToLocal(-Place), B.Radius, R.ToLocal(Keep), N) - B.Radius;
            if (D <= Limit) M.N = R * N, AddPoint(M, R, Place, M.N * -(B.Radius + D / 2), D);
        }
    }
    static float PointHull(const Geometry& G, Vec3 P, float Radius, Vec3 Keep, Vec3& N) { // Расстояние от центра шара до оболочки. Keep - нормаль прошлого касания
        float D = PointHull(G, P, N); if (D > Radius || Dot(N, Keep) > -.5f) return D;
        int Best = 0; for (int F = 1; F < G.Faces; ++F) if (Dot(G.Normal(F), Keep) > Dot(G.Normal(Best), Keep)) Best = F;
        N = G.Normal(Best); return Dot(N, P) - G.Offset(Best);
    }
    static float PointHull(const Geometry& G, Vec3 P, Vec3& N) {
        const Hull& H = G.Base;
        float Gaps[64], Near = 1e30f; Vec3 Closest; int Top = 0;
        for (int I = 0; I < G.Wf4; I += Lanes) (Dot(Wv(P), Wv::Load(&G.N[I], G.Wf4)) - Wf::Load(&G.N[3 * G.Wf4 + I])).Store(Gaps + I);
        for (int F = 1; F < G.Faces; ++F) if (Gaps[F] > Gaps[Top]) Top = F;
        N = G.Normal(Top);
        if (Gaps[Top] <= 0) return Gaps[Top];
        for (int K = -1; K < G.Faces; ++K) { // Сначала самая далёкая грань: чаще всего ответ сразу на ней
            int F = K < 0 ? Top : K; float D = Gaps[F];
            if (D <= 0 || K == Top) continue;
            Vec3 M = G.Normal(F), Q = P - M * D, Best = Q; float Low = 1e30f; bool Inside = true;
            for (int I = H.Start[F], E = H.Start[F + 1], J = E - 1; I < E; J = I++) {
                Vec3 U = G.Point(H.Index[J]), V = G.Point(H.Index[I]) - U;
                if (Dot(Cross(V, M), Q - U) <= 0) continue;
                Inside = false;
                Vec3 S = U + V * std::clamp(Dot(Q - U, V) / Dot(V, V), 0.f, 1.f);
                if (float L = Dot(S - Q, S - Q); L < Low) Low = L, Best = S;
            }
            if (Inside) { N = M; return D; }
            if (float L = Dot(P - Best, P - Best); L < Near) Near = L, Closest = Best;
        }
        float L = std::sqrt(Near);
        if (L > 1e-6f) N = (P - Closest) * (1 / L);
        return L;
    }
    // Для каждой из Faces граней (массив Plane с шагом Step) - наименьшее расстояние до вершин Dots
    static float FaceAxis(const float* Plane, int Step, int Faces, const float* Dots, int Pitch, int Points, float Limit, Vec3 Keep, int& Best) {
        float Gaps[64], Top = -1e30f;
        for (int I = 0; I < Faces; I += Lanes) {
            Wv N = Wv::Load(Plane + I, Step); Wf Low = 1e30f;
            for (int V = 0; V < Points; ++V) Low = Min(Low, N.X * Wf(Dots[V]) + N.Y * Wf(Dots[Pitch + V]) + N.Z * Wf(Dots[2 * Pitch + V]));
            Low = Low - Wf::Load(Plane + 3 * Step + I), Select((Low < Wf(0.f)) & (Dot(N, Wv(Keep)) < Wf(-.5f)), -1e29f, Low).Store(Gaps + I); // Грани с обратной стороны выталкивали бы насквозь
            for (int F = I, E = std::min(I + Lanes, Faces); F < E; ++F) if (Gaps[F] > Top) Top = Gaps[F], Best = F;
            if (Top > Limit) break;
        }
        return Top;
    }
    void HullHull(const Geometry& A, const Geometry& B, const Mat3& R, Vec3 T, float Limit, Vec3 Keep, Manifold& M) const { // SAT с отсечением рёбер по карте Гаусса
        float Pa[3 * 64], Na[4 * 64]; int Fa = 0, Fb = 0, Eb = -1; Hull::Edge Ea{};
        for (int I = 0; I < A.Wf4; I += Lanes) { Wv N = Rotate(R, Wv::Load(&A.N[I], A.Wf4)); N.Store(Na + I, 64), (Wf::Load(&A.N[3 * A.Wf4 + I]) + Dot(N, T)).Store(Na + 192 + I); }
        float Da = FaceAxis(Na, 64, A.Faces, B.P.data(), B.Wp, B.Points, Limit, Keep, Fa);
        if (Da > Limit) { M.Axis = 1 + Fa; return; }
        for (int I = 0; I < A.Wp; I += Lanes) (Rotate(R, Wv::Load(&A.P[I], A.Wp)) + Wv(T)).Store(Pa + I, 64);
        float Db = FaceAxis(B.N.data(), B.Wf4, B.Faces, Pa, 64, A.Points, Limit, -Keep, Fb);
        if (Db > Limit) { M.Axis = 1001 + Fb; return; }
        auto Point = [&](int I) { return Vec3{Pa[I], Pa[64 + I], Pa[128 + I]}; };
        auto Normal = [&](int I) { return Vec3{Na[I], Na[64 + I], Na[128 + I]}; };
        float Bar = std::max(Da, Db) + .005f * Unit, De = Bar; Vec3 Ne, Start, Along; // Ребро нужно, только если оно лучше граней
        for (const Hull::Edge& E : A.Base.Edges) { // Одно ребро A против 8 рёбер B сразу
            Vec3 F = Normal(E.F), G = Normal(E.G), P = Point(E.A);
            float X1 = -Dot(F, P), Y1 = -Dot(G, P), Cos = Dot(F, G); // Предел зазора по всем осям между F и G: если он мал, ребро можно пропустить
            float Reach = X1 > Cos * Y1 && Y1 > Cos * X1 ? std::sqrt((X1 * X1 + Y1 * Y1 - 2 * X1 * Y1 * Cos) / std::max(1 - Cos * Cos, 1e-6f)) : std::max(X1, Y1);
            if (Reach - B.Inner <= De) continue;
            Vec3 V = Point(E.B) - P;
            Wv X = Cross(G, F), Wide = V, Wp = P, Wf1 = F, Wg = G; Wf Small = 1e-6f * Dot(V, V), Zero = 0.f; Wv Out = P - T;
            for (int J = 0; J < B.We; J += Lanes) {
                const float* Q = &B.E[J]; int W = B.We;
                Wf Cba = Dot(Wv::Load(Q, W), X), Dba = Dot(Wv::Load(Q + 3 * W, W), X);
                Wi Cross1 = Cba * Dba < Zero;
                if (!Any(Cross1)) continue;
                Wv Y = Wv::Load(Q + 6 * W, W); Wf Adc = Dot(Wf1, Y), Bdc = Dot(Wg, Y);
                Wi Hit = Cross1 & (Adc * Bdc < Zero) & (Cba * Bdc > Zero);
                if (!Any(Hit)) continue;
                Wv U = Wv::Load(Q + 12 * W, W), N = Cross(Wide, U); Wf L = Dot(N, N);
                Hit = Hit & (L > Small * Dot(U, U));
                Wf D = Dot(N, Wv::Load(Q + 9 * W, W) - Wp) / Sqrt(Max(L, 1e-30f)), S = Select(Dot(N, Out) < Zero, -1.f, 1.f);
                D = Select(Hit, D * S, -1e30f);
                if (!Any(D > Wf(De))) continue;
                float Gaps[8]; D.Store(Gaps);
                for (int K = 0; K < Lanes; ++K) if (Gaps[K] > De && (Gaps[K] > 0 || Dot(N[K] * S[K], Keep) > -.5f * Length(N[K]))) De = Gaps[K], Ea = E, Eb = J + K, Ne = Normalize(N[K]) * S[K], Start = P, Along = V;
                if (De > Limit) return;
            }
        }
        if (De > Bar) { // Контакт ребро-ребро
            Hull::Edge E = B.Base.Edges[std::min(Eb, B.Edges - 1)];
            Vec3 P = B.Point(E.A), U = B.Point(E.B) - P, V = Along, W = Start - P;
            float Vv = Dot(V, V), Vr = Dot(V, U), Rr = Dot(U, U), S = std::clamp((Vr * Dot(U, W) - Rr * Dot(V, W)) / (Vv * Rr - Vr * Vr), 0.f, 1.f), K = std::clamp((Vr * S + Dot(U, W)) / Rr, 0.f, 1.f);
            M.N = Ne, AddPoint(M, R, T, (Start + V * S + P + U * K) * .5f, De);
            return;
        }
        bool Flip = Db > Da + .002f * Unit; // Контакт с гранью: отсекаем встречную грань боковыми плоскостями
        const Hull &Hr = Flip ? B.Base : A.Base, &Hi = Flip ? A.Base : B.Base;
        auto Rp = [&](int I) { return Flip ? B.Point(I) : Point(I); };
        auto Ip = [&](int I) { return Flip ? Point(I) : B.Point(I); };
        int F = Flip ? Fb : Fa, G = 0, Faces = Flip ? A.Faces : B.Faces;
        Vec3 N = Flip ? B.Normal(F) : Normal(F), Poly[2][48]; float Off = Flip ? B.Offset(F) : Na[192 + F], Low = 2;
        for (int K = 0; K < Faces; ++K) if (float D = Dot(N, Flip ? Normal(K) : B.Normal(K)); D < Low) Low = D, G = K;
        int Count = 0, Side = 0;
        for (int K = Hi.Start[G]; K < Hi.Start[G + 1]; ++K) Poly[0][Count++] = Ip(Hi.Index[K]);
        Vec3 U = Rp(Hr.Index[Hr.Start[F + 1] - 1]);
        for (int K = Hr.Start[F], E = Hr.Start[F + 1]; K < E && Count; ++K) {
            Vec3 Next = Rp(Hr.Index[K]), S = Cross(Next - U, N);
            float Dist[48], Far = -1e30f, Edge = Dot(S, U);
            for (int P = 0; P < Count; ++P) Dist[P] = Dot(S, Poly[Side][P]) - Edge, Far = std::max(Far, Dist[P]);
            U = Next;
            if (Far <= 0) continue; // Многоугольник целиком внутри
            Vec3 *From = Poly[Side], *To = Poly[Side ^= 1]; int Size = 0;
            for (int P = 0, Q = Count - 1; P < Count; Q = P++) {
                float X = Dist[Q], Y = Dist[P];
                if (X * Y < 0) To[Size++] = From[Q] + (From[P] - From[Q]) * (X / (X - Y));
                if (Y <= 0) To[Size++] = From[P];
            }
            Count = Size;
        }
        Vec3* P = Poly[Side]; float Gaps[48]; int Kept = 0;
        for (int K = 0; K < Count; ++K) if (float D = Dot(N, P[K]) - Off; D <= Limit) P[Kept] = P[K] - N * (D / 2), Gaps[Kept++] = D;
        if (!Kept) return;
        M.N = Flip ? -N : N;
        int Pick[4] = {0, 1, 2, 3}, Size = std::min(Kept, 4);
        if (Kept > 4) { // Оставляем 4 точки: самую глубокую, самую дальнюю и две крайние по бокам
            Vec3 D = Perpendicular(N);
            auto Choose = [&](auto Score) { int Best = 0; float Top = Score(0); for (int K = 1; K < Kept; ++K) if (float X = Score(K); X > Top) Top = X, Best = K; return Best; };
            Pick[0] = Choose([&](int K) { return Dot(P[K] - P[0], D) * .01f - Gaps[K]; });
            Pick[1] = Choose([&](int K) { Vec3 V = P[K] - P[Pick[0]]; return Dot(V, V); });
            Vec3 S = Cross(P[Pick[1]] - P[Pick[0]], N);
            Pick[2] = Choose([&](int K) { return Dot(P[K] - P[Pick[0]], S); });
            Pick[3] = Choose([&](int K) { return -Dot(P[K] - P[Pick[0]], S); });
        }
        for (int K = 0; K < Size; ++K) AddPoint(M, R, T, P[Pick[K]], Gaps[Pick[K]]);
    }
};

} // namespace Frozen
