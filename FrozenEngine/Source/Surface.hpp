#pragma once
#include "Jobs.hpp"
#include "Terrain.hpp"
#include <chrono>
#include <cstring>
#include <memory>
#include <unordered_map>

namespace Frozen {

struct Patch { // Готовая сетка одного узла: суша, юбка (закрывает щели между уровнями) и вода
    struct Vertex { uint16_t X, Y, Z; uint8_t Nu, Nv, M[3], Corner; }; // 12 байт. Место в узле, нормаль в октаэдре, до трёх материалов треугольника и какой из них у этой вершины. У воды M[1] - глубина
    static constexpr float Step = 1800; // Делений на клетку: место = (число / Step - 2) * размер клетки + начало узла
    Cell3 At; int Level = 0, Land = 0, Skirt = 0, Sea = 0; // Сколько индексов в каждой части
    std::vector<Vertex> Vertices; std::vector<uint16_t> Index; Vec3 Low, High; uint32_t Version = 0; // Version растёт при каждой перестройке
    uint32_t Gpu[3] = {}, Sent = 0; // Буферы видеокарты и версия, которая в них лежит
    std::vector<std::pair<Vec3, Vec3>> Blocks; // Сплошные коробки внутри суши: заслоняют всё, что за ними
    float Cell() const { return Terrain::Cell * float(1 << Level); }
    Vec3 Base() const { return Vec3{(float)At.X, (float)At.Y, (float)At.Z} * (Cell() * Terrain::Side); }
    Vec3 Place(const Vertex& V) const { return Base() + (Vec3{(float)V.X, (float)V.Y, (float)V.Z} / Step - Vec3{2, 2, 2}) * Cell(); }
    static Vec3 Normal(const Vertex& V) { float X = V.Nu / 127.5f - 1, Z = V.Nv / 127.5f - 1, Y = 1 - std::fabs(X) - std::fabs(Z); if (Y < 0) { float T = X; X = (1 - std::fabs(Z)) * (X < 0 ? -1 : 1), Z = (1 - std::fabs(T)) * (Z < 0 ? -1 : 1); } return Normalize({X, Y, Z}); }
    size_t Bytes() const { return sizeof(*this) + Vertices.capacity() * sizeof(Vertex) + Index.capacity() * 2; }
};

// Рельеф в виде сеток: рядом - кубик к кубику, дальше - узлы вдвое, вчетверо и так далее крупнее. Перестраивает только то, что изменилось, и не дольше заданного времени за кадр
class Surface {
public:
    float Detail = 1;       // На каком расстоянии (в размерах узла) он делится на восемь мелких: больше - подробнее
    float Flat = .035f;     // Отклонение от плоскости (в клетках), при котором соседние клетки сливаются
    std::vector<Patch*> Shown; // Что рисовать сейчас: узлы не перекрываются
    std::vector<uint32_t> Retired; // Буферы видеокарты от выгруженных узлов: рендерер их удаляет
    struct { int Built = 0, Waiting = 0, Nodes = 0; float Milliseconds = 0; } Stats;

    void Update(const Terrain& T, Vec3 Eye, float Far, float Budget = 2, int Threads = 0) { // Budget - миллисекунды на перестройку за кадр, меньше 0 - без ограничения
        Read(T); auto Start = std::chrono::steady_clock::now(); auto Spent = [&] { return std::chrono::duration<float, std::milli>(std::chrono::steady_clock::now() - Start).count(); };
        Stats.Built = 0, ++Clock; if (Clock % 128 == 0) Trim();
        for (bool First = true;; First = false) {
            Shown.clear(), Queue.clear(); for (auto& [K, N] : Nodes[Top]) Visit(*N, Eye, Far);
            Stats.Waiting = (int)Queue.size(); if (Queue.empty() || (!First && Budget >= 0 && Spent() > Budget)) break;
            std::sort(Queue.begin(), Queue.end(), [](auto& A, auto& B) { return A.first < B.first; }); // Сначала ближние
            int Batch = Budget < 0 ? 256 : std::max(4, JobPool::Shared().Size(Threads) * 2); if ((int)Queue.size() > Batch) Queue.resize(Batch);
            JobPool::Shared().Run((int)Queue.size(), Threads, [&](int I) { Build(T, *Queue[I].second); }); Stats.Built += (int)Queue.size();
        }
        Stats.Milliseconds = Spent(); Stats.Nodes = 0; for (auto& L : Nodes) Stats.Nodes += (int)L.size();
    }
    size_t Bytes() const { size_t S = Mips.size() * (sizeof(Mip) + 48); for (auto& [K, M] : Mips) S += M.Cells ? Small * 3 : 0; for (auto& L : Nodes) for (auto& [K, N] : L) S += N->Mesh.Bytes() + 64; return S; }
    void Clear() { *this = {}; }
    void Unload() { // Выбросить все сетки, но запомнить их буферы в видеокарте: удалить их сможет только поток рендерера
        std::vector<uint32_t> Old = std::move(Retired); for (auto& L : Nodes) for (auto& [K, N] : L) if (N->Mesh.Gpu[0]) Old.insert(Old.end(), N->Mesh.Gpu, N->Mesh.Gpu + 3);
        Clear(), Retired = std::move(Old);
    }

    static constexpr int Levels = 7, Top = Levels - 1; // Самый крупный узел - 8192 единицы
private:
    static constexpr int Side = Terrain::Side, Wide = Side + 2, Plane = Wide * Wide, Small = 512 + 64 + 8 + 1; // Mip хранит уменьшенный кусок: 8, 4, 2 и 1 клетка на сторону
    struct Node { Patch Mesh; bool Stale = true; uint32_t Seen = 0; };
    struct Mip { bool Flat = true; Voxel Fill; std::unique_ptr<Voxel[]> Cells; };
    struct Grid { uint8_t Solid[Plane * Wide], Water[Plane * Wide], Kind[Plane * Wide]; }; // Порядок Y, X, Z с запасом в одну клетку с каждой стороны
    std::unordered_map<uint64_t, std::unique_ptr<Node>> Nodes[Levels]; std::unordered_map<uint64_t, Mip> Mips; std::unordered_map<uint64_t, int> Count[Levels]; // Count - сколько кусков внутри узла
    std::vector<std::pair<float, Node*>> Queue; uint32_t Known = 0, Clock = 0;
    static int At(int X, int Y, int Z) { return Y + 1 + Wide * (X + 1 + Wide * (Z + 1)); }
    static uint64_t Key(Cell3 C) { return Terrain::Key(C); }

    void Read(const Terrain& T) { // Узнать, что изменилось с прошлого раза
        if (Known == T.Version) return;
        std::vector<Terrain::Change> All; if (Known < T.Forgot || T.Version < Known) { Clear(); for (auto& [K, C] : T.All()) All.push_back({0, K, {0, 0, 0}, {31, 31, 31}}); }
        else for (auto It = std::upper_bound(T.Log.begin(), T.Log.end(), Known, [](uint32_t V, auto& C) { return V < C.Version; }); It != T.Log.end(); ++It) All.push_back(*It);
        std::vector<std::pair<const Terrain::Chunk*, Mip*>> Work;
        for (auto& E : All) {
            Cell3 C = Terrain::FromKey(E.Key); const Terrain::Chunk* K = T.Find(C); auto It = Mips.find(E.Key);
            if (!K) { if (It != Mips.end()) { Mips.erase(It); for (int L = 0; L < Levels; ++L) if (auto N = Count[L].find(Key({C.X >> L, C.Y >> L, C.Z >> L})); N != Count[L].end() && !--N->second) Count[L].erase(N); } }
            else { if (It == Mips.end()) { It = Mips.emplace(E.Key, Mip{}).first; for (int L = 0; L < Levels; ++L) ++Count[L][Key({C.X >> L, C.Y >> L, C.Z >> L})]; } Work.push_back({K, &It->second}); }
            for (int L = 0; L < Levels; ++L) { // Узел видит на клетку дальше своих границ, поэтому правка у края касается и соседей
                int A[3], B[3]; const int O[3] = {C.X, C.Y, C.Z}; for (int I = 0; I < 3; ++I) A[I] = ((((O[I] << 5) + E.Low[I]) >> L) - 1) >> 5, B[I] = ((((O[I] << 5) + E.High[I]) >> L) + 1) >> 5;
                for (int Z = A[2]; Z <= B[2]; ++Z) for (int Y = A[1]; Y <= B[1]; ++Y) for (int X = A[0]; X <= B[0]; ++X) { auto& N = Nodes[L][Key({X, Y, Z})]; if (!N) N = std::make_unique<Node>(), N->Mesh.At = {X, Y, Z}, N->Mesh.Level = L; N->Stale = true; }
            }
        }
        std::sort(Work.begin(), Work.end(), [](auto& A, auto& B) { return A.second < B.second; }); Work.erase(std::unique(Work.begin(), Work.end()), Work.end());
        JobPool::Shared().Run(((int)Work.size() + 15) / 16, 0, [&](int G) { for (size_t I = G * 16; I < std::min(Work.size(), size_t(G + 1) * 16); ++I) Shrink(T, *Work[I].first, *Work[I].second); });
        Known = T.Version;
    }
    static void Shrink(const Terrain& T, const Terrain::Chunk& K, Mip& M) { // Уменьшенные копии куска
        M.Flat = K.Plain(), M.Fill = K.Fill; if (M.Flat) { M.Cells = nullptr; return; }
        if (!M.Cells) M.Cells = std::make_unique<Voxel[]>(Small);
        uint32_t Solid[512] = {}; uint8_t Wet[512][4] = {}, Kind[512] = {}, High[512] = {}; Voxel Line[Side];
        for (int C = 0; C < Terrain::Area; ++C) {
            T.Unpack(&K, C, Line); int Base = ((C & 31) >> 2) * 8 + (C >> 7) * 64;
            for (int Y = 0; Y < Side; ++Y) { const Voxel& V = Line[Y]; int I = Base + (Y >> 2); Solid[I] += V.Solid, Wet[I][Y & 3] = std::max(Wet[I][Y & 3], V.Water); if (V.Solid > 100 && (Y & 3) + 1 > High[I]) High[I] = uint8_t((Y & 3) + 1), Kind[I] = (uint8_t)V.Kind; else if (V.Solid && !Kind[I]) Kind[I] = (uint8_t)V.Kind; }
        }
        for (int I = 0; I < 512; ++I) M.Cells[I] = {Material(Kind[I]), uint8_t(Solid[I] / 64), uint8_t((Wet[I][0] + Wet[I][1] + Wet[I][2] + Wet[I][3]) / 4)};
        for (int S = 4, From = 0, To = 512; S; From = To, To += S * S * S, S /= 2) for (int I = 0; I < S * S * S; ++I) M.Cells[To + I] = Merge([&](int K) { int Y = I % S * 2 + (K & 1), X = I / S % S * 2 + (K >> 1 & 1), Z = I / S / S * 2 + (K >> 2); return M.Cells[From + Y + X * S * 2 + Z * S * S * 4]; });
    }
    template <class Fn> static Voxel Merge(Fn&& Of) { // 8 клеток в одну: доля твёрдого - среднее, вода - её уровень в каждом из двух слоёв, материал - верхний заметный
        int S = 0, W[2] = {}; Material K = Material::Air; for (int I = 0; I < 8; ++I) { Voxel V = Of(I); S += V.Solid, W[I & 1] = std::max<int>(W[I & 1], V.Water); if (V.Solid && (K == Material::Air || (V.Solid > 100 && I & 1))) K = V.Kind; }
        return {K, uint8_t(S / 8), uint8_t((W[0] + W[1]) / 2)};
    }

    bool Visit(Node& N, Vec3 Eye, float Far) { // Выбор узлов: true - узел целиком готов к показу
        N.Seen = Clock; Patch& P = N.Mesh; float Size = P.Cell() * Side; Vec3 Low = P.Base(), D = Max(Max(Low - Eye, Eye - Low - Vec3{Size, Size, Size}), {}); float Away = Length(D);
        if (Away > Far) return true;
        if (P.Level && Away < Size * Detail) { // Делим, если все дети уже построены: до этого момента видна грубая версия
            Node* Kids[8]; int Made = 0; bool Ready = true; size_t Mark = Shown.size();
            for (int I = 0; I < 8; ++I) if (auto It = Nodes[P.Level - 1].find(Key({P.At.X * 2 + (I & 1), P.At.Y * 2 + (I >> 1 & 1), P.At.Z * 2 + (I >> 2)})); It != Nodes[P.Level - 1].end()) Kids[Made++] = It->second.get();
            for (int I = 0; I < Made; ++I) Ready &= Visit(*Kids[I], Eye, Far);
            if (Ready) return true;
            Shown.resize(Mark);
        }
        if (N.Stale) Queue.push_back({Away / Size, &N}); // Устаревшую сетку показываем, пока не готова новая
        if (!P.Version) return false;
        if (P.Land + P.Sea) Shown.push_back(&P);
        return true;
    }

    void Trim() { // Выгрузить сетки, которые давно не нужны
        for (int L = 0; L < Top; ++L) for (auto& [K, N] : Nodes[L]) if (Patch& P = N->Mesh; P.Version && Clock - N->Seen > 900) { if (P.Gpu[0]) Retired.insert(Retired.end(), P.Gpu, P.Gpu + 3); Cell3 At = P.At; P = {}, P.At = At, P.Level = L, N->Stale = true; }
    }

    // ---------- Построение сетки узла ----------
    bool Sample(const Terrain& T, const Patch& P, Grid& G) const { // Собрать 34x34x34 клетки нужной крупности. false - поверхности здесь точно нет
        const int L = P.Level; const Cell3 O{P.At.X * Side, P.At.Y * Side, P.At.Z * Side}; bool Any = false;
        for (int I = 0; I < 8 && !Any; ++I) Any = Count[L].count(Key(P.At + Cell3{I & 1, I >> 1 & 1, I >> 2}));
        if (!Any) return false;
        std::memset(&G, 0, sizeof(G));
        auto Put = [&](int X, int Y, int Z, Voxel V) { int I = At(X, Y, Z); G.Solid[I] = V.Solid, G.Water[I] = V.Water, G.Kind[I] = (uint8_t)V.Kind; };
        auto Block = [&](Cell3 C, int S, auto&& Of) { // Кусок C даёт S клеток на сторону
            Cell3 F{C.X * S - O.X, C.Y * S - O.Y, C.Z * S - O.Z}; int X0 = std::max(F.X, -1), X1 = std::min(F.X + S, Side + 1), Y0 = std::max(F.Y, -1), Y1 = std::min(F.Y + S, Side + 1), Z0 = std::max(F.Z, -1), Z1 = std::min(F.Z + S, Side + 1);
            for (int Z = Z0; Z < Z1; ++Z) for (int X = X0; X < X1; ++X) Of(X - F.X, Z - F.Z, Y0 - F.Y, Y1 - F.Y, X, Z, F.Y);
        };
        auto Take = [&](Cell3 C) {
            auto It = Mips.find(Key(C)); if (It == Mips.end()) return; const Mip& M = It->second; int S = L < 5 ? Side >> L : 1;
            if (M.Flat) { Block(C, S, [&](int, int, int A, int B, int X, int Z, int Fy) { for (int Y = A; Y < B; ++Y) Put(X, Fy + Y, Z, M.Fill); }); return; }
            const Terrain::Chunk* K = T.Find(C); if (!K) return;
            if (L < 2) { // Мелкие уровни читаем прямо из куска
                Voxel Line[4][Side];
                if (!L) Block(C, S, [&](int U, int W, int A, int B, int X, int Z, int Fy) { T.Unpack(K, U + W * 32, Line[0]); for (int Y = A; Y < B; ++Y) Put(X, Fy + Y, Z, Line[0][Y]); });
                else Block(C, S, [&](int U, int W, int A, int B, int X, int Z, int Fy) { for (int I = 0; I < 4; ++I) T.Unpack(K, U * 2 + (I & 1) + (W * 2 + (I >> 1)) * 32, Line[I]); for (int Y = A; Y < B; ++Y) Put(X, Fy + Y, Z, Merge([&](int I) { return Line[I >> 1][Y * 2 + (I & 1)]; })); });
                return;
            }
            int From = L == 2 ? 0 : L == 3 ? 512 : L == 4 ? 576 : 584; Block(C, S, [&](int U, int W, int A, int B, int X, int Z, int Fy) { for (int Y = A; Y < B; ++Y) Put(X, Fy + Y, Z, M.Cells[From + Y + S * (U + S * W)]); });
        };
        if (L < 6) { // Спускаемся по непустым узлам к кускам
            auto Down = [&](auto&& Self, int Level, Cell3 C) -> void {
                if (!Count[Level].count(Key(C))) return;
                int S = (Side << Level) >> L, X = C.X * S - O.X, Y = C.Y * S - O.Y, Z = C.Z * S - O.Z; if (X > Side || Y > Side || Z > Side || X + S < 0 || Y + S < 0 || Z + S < 0) return;
                if (!Level) Take(C); else for (int I = 0; I < 8; ++I) Self(Self, Level - 1, {C.X * 2 + (I & 1), C.Y * 2 + (I >> 1 & 1), C.Z * 2 + (I >> 2)});
            };
            for (int Z = -1; Z < 2; ++Z) for (int Y = -1; Y < 2; ++Y) for (int X = -1; X < 2; ++X) Down(Down, L, P.At + Cell3{X, Y, Z});
        } else { // Здесь одна клетка больше куска: усредняем
            std::vector<int> Sum(Plane * Wide * 3); // Твёрдое и уровень воды в двух слоях
            auto Down = [&](auto&& Self, int Level, Cell3 C) -> void {
                if (!Count[Level].count(Key(C))) return;
                int X = (C.X << Level) >> (L - 5), Y = (C.Y << Level) >> (L - 5), Z = (C.Z << Level) >> (L - 5);
                if (!Level) { X -= O.X, Y -= O.Y, Z -= O.Z; if (X < -1 || Y < -1 || Z < -1 || X > Side || Y > Side || Z > Side) return; const Mip& M = Mips.at(Key(C)); Voxel V = M.Flat ? M.Fill : M.Cells[584]; int I = At(X, Y, Z); int& W = Sum[I + Plane * Wide * (1 + (C.Y & 1))]; Sum[I] += V.Solid, W = std::max<int>(W, V.Water); if (V.Solid > 60 || !G.Kind[I]) G.Kind[I] = (uint8_t)V.Kind; return; }
                for (int I = 0; I < 8; ++I) Self(Self, Level - 1, {C.X * 2 + (I & 1), C.Y * 2 + (I >> 1 & 1), C.Z * 2 + (I >> 2)});
            };
            for (int Z = -1; Z < 2; ++Z) for (int Y = -1; Y < 2; ++Y) for (int X = -1; X < 2; ++X) Down(Down, L, P.At + Cell3{X, Y, Z});
            static_assert(Levels == 7); for (int I = 0; I < Plane * Wide; ++I) G.Solid[I] = uint8_t(Sum[I] / 8), G.Water[I] = uint8_t((Sum[I + Plane * Wide] + Sum[I + Plane * Wide * 2]) / 2);
        }
        if (L) for (int C = 0; C < Plane; ++C) for (int Y = 1; Y < Wide - 1; ++Y) { // Тонкий слой при усреднении пропал бы совсем: оставляем его тонким, но видимым
            uint8_t* S = &G.Solid[C * Wide + Y]; if (S[0] > 40 && S[0] < 128 && S[-1] < 128 && S[1] < 128 && S[0] >= S[1] && S[0] > S[-1]) S[0] = 140; }
        return true;
    }
    static bool Mine(int X, int Y, int Z) { return std::min({X, Y, Z}) >= 0 && std::max({X, Y, Z}) < Side; } // Ребро решётки с таким началом рисует этот узел
    struct Point { Vec3 P, N; int X, Y, Z; uint8_t Kind; bool Free; int Same; }; // Same - вершина, в которую эта слилась
    void Build(const Terrain& T, Node& N) const {
        static thread_local Grid G; static thread_local std::vector<Point> Points; static thread_local std::vector<int> Where;
        Patch& P = N.Mesh; N.Stale = false, ++P.Version, P.Land = P.Skirt = P.Sea = 0, P.Vertices.clear(), P.Index.clear(), P.Blocks.clear(), P.Low = {1e30f, 1e30f, 1e30f}, P.High = -P.Low;
        if (!Sample(T, P, G)) { P.Vertices.shrink_to_fit(), P.Index.shrink_to_fit(); return; }
        std::vector<uint16_t> Skirt; Net(G, G.Solid, false, P, Points, Where, Skirt); P.Land = (int)P.Index.size(), P.Index.insert(P.Index.end(), Skirt.begin(), Skirt.end()), P.Skirt = (int)Skirt.size();
        if (std::any_of(G.Water, G.Water + Plane * Wide, [](uint8_t W) { return W > 0; })) { // Вода вместе с берегом: так её поверхность доходит до самой суши
            static thread_local uint8_t Field[Plane * Wide]; for (int I = 0; I < Plane * Wide; ++I) Field[I] = std::max(G.Water[I], G.Solid[I]); // Доли - это высоты: где вода выше дна, там видна вода
            static thread_local uint8_t Was[Plane * Wide]; std::memcpy(Was, G.Water, sizeof(Was)); // Дальше вода заходит под берег на одну клетку с тем же уровнем, поэтому между ней и сушей нет щели
            auto Wet = [&](int I) { return Was[I] > G.Solid[I]; };
            for (int Z = 0; Z < Wide; ++Z) for (int X = 0; X < Wide; ++X) for (int K = 0; K < 4; ++K) { int Nx = X + (K == 0) - (K == 1), Nz = Z + (K == 2) - (K == 3); if (Nx < 0 || Nz < 0 || Nx >= Wide || Nz >= Wide) continue; const int C = Wide * (X + Wide * Z), D = Wide * (Nx + Wide * Nz); for (int Y = 0; Y + 1 < Wide; ++Y) if (Wet(D + Y) && !Wet(C + Y) && (G.Solid[C + Y] > 127 || G.Solid[C + Y] >= Was[D + Y]) && !Wet(D + Y + 1) && G.Solid[D + Y + 1] < 128) Field[C + Y] = Was[D + Y], G.Water[C + Y] = 1, Field[C + Y + 1] = std::min(Field[C + Y + 1], uint8_t(std::min(127, (int)G.Solid[D + Y + 1]))); }
            int Before = (int)P.Index.size(); Net(G, Field, true, P, Points, Where, Skirt); P.Sea = (int)P.Index.size() - Before;
        }
        P.Vertices.shrink_to_fit(), P.Index.shrink_to_fit(); for (auto& V : P.Vertices) { Vec3 Q = P.Place(V); P.Low = Min(P.Low, Q), P.High = Max(P.High, Q); }
        if (P.Level < 3) for (int Z = 0; Z < Side; Z += 8) for (int X = 0; X < Side; X += 8) { // Сплошные столбы 8x8 от дна куска - заслоны для отсечения невидимого
            int Top = Side; for (int C = 0; C < 64 && Top > 2; ++C) { int Y = 0; const uint8_t* S = &G.Solid[At(X + (C & 7), 0, Z + (C >> 3))]; while (Y < Top && S[Y] > 250) ++Y; Top = Y; }
            if (Top > 2) { Vec3 B = P.Base(); float C = P.Cell(); P.Blocks.push_back({B + Vec3{(float)X, 0, (float)Z} * C, B + Vec3{X + 8.f, (float)Top, Z + 8.f} * C}); }
        }
    }
    void Net(const Grid& G, const uint8_t* F, bool Sea, Patch& Out, std::vector<Point>& Points, std::vector<int>& Where, std::vector<uint16_t>& Skirt) const { // Сетка поверхности F = 0.5: по вершине на каждую клетку между центрами кубиков, где поверхность проходит
        uint64_t Mask[Plane], Wet[Plane]; Points.clear(); constexpr int Row = Side + 1; Where.assign(Row * Row * Row, -1);
        for (int C = 0; C < Plane; ++C) { uint64_t M = 0, W = 0; const uint8_t *S = F + C * Wide, *U = G.Water + C * Wide, *D = G.Solid + C * Wide; for (int Y = 0; Y < Wide; ++Y) M |= uint64_t(S[Y] > 127) << Y, W |= uint64_t(U[Y] > D[Y] || U[Y] == 1) << Y; Mask[C] = M, Wet[C] = W; }
        auto Slot = [&](int X, int Y, int Z) -> int& { return Where[(Y + 1) + Row * ((X + 1) + Row * (Z + 1))]; }; const float Size = Out.Cell();
        for (int Z = -1; Z < Side; ++Z) for (int X = -1; X < Side; ++X) {
            int C = X + 1 + Wide * (Z + 1); uint64_t A = Mask[C], B = Mask[C + 1], D = Mask[C + Wide], E = Mask[C + Wide + 1], Any = A | B | D | E, All = A & B & D & E;
            for (uint64_t Active = (Any | Any >> 1) & ~(All & All >> 1) & ((1ull << Row) - 1); Active; Active &= Active - 1) {
                int Y = std::countr_zero(Active) - 1, I = At(X, Y, Z); float V[8]; for (int K = 0; K < 8; ++K) V[K] = F[I + (K >> 1 & 1) + (K & 1) * Wide + (K >> 2) * Plane]; // Бит 0 - X, 1 - Y, 2 - Z
                Vec3 P; int N = 0; bool Free = true; // Free - вершиной не пользуются соседние узлы
                for (int K = 0; K < 8; ++K) for (int Axis = 1; Axis < 8; Axis *= 2) if (!(K & Axis) && (V[K] > 127) != (V[K | Axis] > 127)) { Free &= Mine(X + (K & 1), Y + (K >> 1 & 1), Z + (K >> 2)); float S = (127.5f - V[K]) / (V[K | Axis] - V[K]); P += Vec3{K & 1 ? 1.f : Axis == 1 ? S : 0, K & 2 ? 1.f : Axis == 2 ? S : 0, K & 4 ? 1.f : Axis == 4 ? S : 0}, ++N; }
                Vec3 Slope{V[0] + V[2] + V[4] + V[6] - V[1] - V[3] - V[5] - V[7], V[0] + V[1] + V[4] + V[5] - V[2] - V[3] - V[6] - V[7], V[0] + V[1] + V[2] + V[3] - V[4] - V[5] - V[6] - V[7]};
                uint8_t Kind = 0; if (Sea) { int Deep = 0; for (int K = 0; K < 4; ++K) { int J = I + (K & 1) * Wide + (K >> 1) * Plane + 1, Down = 0; for (int H = Y + 1; H >= -1 && G.Solid[J] < 128; --H, --J) Down += G.Water[J]; Deep = std::max(Deep, Down); } Kind = uint8_t(std::min(31.f, Deep / 255.f * Size * .5f) * 8); } // Глубина под поверхностью: от 0 до 62 единиц
                else { float Best = -1; for (int K = 0; K < 8; ++K) if (float W = V[K] + (K & 2 ? 40 : 0); V[K] > 127 && W > Best) Best = W, Kind = G.Kind[I + (K >> 1 & 1) + (K & 1) * Wide + (K >> 2) * Plane]; }
                Slot(X, Y, Z) = (int)Points.size(), Points.push_back({P / (float)N + Vec3{X + .5f, Y + .5f, Z + .5f}, Dot(Slope, Slope) > 1 ? Normalize(Slope) : Vec3{0, 1, 0}, X, Y, Z, Kind, Free, (int)Points.size()});
            }
        }
        if (Points.empty()) return;
        // Плоские места: сливаем клетки по 8, потом такие восьмёрки ещё по 8 и так далее. Клетки, общие с соседними узлами, не трогаем, чтобы узлы сходились без щелей
        struct Heap { Vec3 P, N; int Size, First; uint8_t Kind; bool Fine; }; static thread_local std::vector<Heap> Heaps; static thread_local std::vector<int> Alive, Next; Alive.resize(Points.size()); for (size_t I = 0; I < Points.size(); ++I) Alive[I] = (int)I;
        for (int S = 2; S <= 16; S *= 2) {
            const int R = Side / S; Heaps.assign(R * R * R, {}); auto Find = [&](const Point& Q) -> Heap* { int X = Q.X / S, Y = Q.Y / S, Z = Q.Z / S; return std::min({Q.X, Q.Y, Q.Z}) >= 0 ? &Heaps[Y + R * (X + R * Z)] : nullptr; };
            for (int I : Alive) { Point& Q = Points[I]; Heap* H = Find(Q); if (!H) { Q.Free = false; continue; } if (!H->Size) H->First = I, H->Kind = Q.Kind, H->Fine = true; H->P += Q.P, H->N += Q.N, ++H->Size, H->Fine &= Q.Free && (Sea ? std::abs(H->Kind - Q.Kind) < 24 || (H->Kind > 160 && Q.Kind > 160) : H->Kind == Q.Kind); }
            for (Heap& H : Heaps) if (H.Size > 1) H.P = H.P / (float)H.Size, H.N = Normalize(H.N);
            for (int I : Alive) { Point& Q = Points[I]; if (Heap* H = Find(Q); H && H->Size > 1 && (std::fabs(Dot(Q.P - H->P, H->N)) > Flat || Dot(Q.N, H->N) < .985f)) H->Fine = false; }
            Next.clear(); bool Any = false;
            for (int I : Alive) { Point& Q = Points[I]; Heap* H = Find(Q); if (!H) { Next.push_back(I); continue; } if (!H->Fine) { Q.Free = false, Next.push_back(I); continue; } Any = true; if (H->First == I) { if (H->Size > 1) Q.P = H->P, Q.N = H->N; Next.push_back(I); } else Q.Same = H->First; }
            Alive.swap(Next); if (!Any) break;
        }
        auto Root = [&](int I) { while (Points[I].Same != I) I = Points[I].Same; return I; };
        std::vector<int> Made(Points.size(), -1); // Номер готовой вершины
        auto Pack = [&](const Point& Q, Vec3 P, uint8_t A, uint8_t B, uint8_t C, uint8_t Corner) {
            Vec3 N = Q.N * (1 / (std::fabs(Q.N.X) + std::fabs(Q.N.Y) + std::fabs(Q.N.Z))); float U = N.X, V = N.Z; if (N.Y < 0) U = (1 - std::fabs(N.Z)) * (N.X < 0 ? -1 : 1), V = (1 - std::fabs(N.X)) * (N.Z < 0 ? -1 : 1);
            auto Part = [](float X) { return (uint16_t)std::clamp((X + 2) * Patch::Step + .5f, 0.f, 65535.f); }; Out.Vertices.push_back({Part(P.X), Part(P.Y), Part(P.Z), uint8_t(U * 127.5f + 128), uint8_t(V * 127.5f + 128), {A, B, C}, Corner}); return (int)Out.Vertices.size() - 1;
        };
        auto Shared = [&](int I) { if (Made[I] < 0) { const Point& Q = Points[I]; Made[I] = Sea ? Pack(Q, Q.P, (uint8_t)Material::Water, Q.Kind, 0, 0) : Pack(Q, Q.P, Q.Kind, Q.Kind, Q.Kind, 0); } return Made[I]; };
        auto Face = [&](int A, int B, int C) {
            if (A == B || B == C || A == C || Out.Vertices.size() > 65500) return;
            uint8_t K[3] = {Points[A].Kind, Points[B].Kind, Points[C].Kind};
            if (Sea || (K[0] == K[1] && K[1] == K[2])) for (int I : {A, B, C}) Out.Index.push_back((uint16_t)Shared(I));
            else { int Corner = 0; for (int I : {A, B, C}) Out.Index.push_back((uint16_t)Pack(Points[I], Points[I].P, K[0], K[1], K[2], (uint8_t)Corner++)); } // На стыке материалов у треугольника свои вершины: в них записаны все три материала
        };
        auto Quad = [&](int A, int B, int C, int D, bool Flip) {
            if (A < 0 || B < 0 || C < 0 || D < 0) return;
            int Raw[4] = {A, B, C, D}; A = Root(A), B = Root(B), C = Root(C), D = Root(D); if (Flip) std::swap(B, D), std::swap(Raw[1], Raw[3]);
            if (Dot(Points[A].N, Points[C].N) + (Dot(Points[A].P - Points[C].P, Points[A].P - Points[C].P) <= Dot(Points[B].P - Points[D].P, Points[B].P - Points[D].P) ? .02f : 0) >= Dot(Points[B].N, Points[D].N) + .01f) Face(A, B, C), Face(A, C, D); else Face(B, C, D), Face(B, D, A); // Делим по той диагонали, вдоль которой поверхность ровнее
            if (!Sea) for (int I = 0; I < 4; ++I) { // Юбка вдоль края узла
                const Point &P = Points[Raw[I]], &Q = Points[Raw[(I + 1) & 3]]; if (std::min({P.X, P.Y, P.Z, Q.X, Q.Y, Q.Z}) >= 0 && std::max({P.X, P.Y, P.Z, Q.X, Q.Y, Q.Z}) < Side - 1) continue;
                int O[3] = {std::max(P.X, Q.X), std::max(P.Y, Q.Y), std::max(P.Z, Q.Z)}, V = P.X != Q.X ? 1 : 0, W = P.Z != Q.Z ? 1 : 2; bool Rim = false; // За этим ребром сетки - 4 ребра решётки. Если поверхность пересекает хоть одно чужое, дальше рисует сосед
                for (int K = 0; K < 4; ++K) { int A[3] = {O[0], O[1], O[2]}, B[3]; A[K & 1 ? W : V] += K >> 1; std::copy_n(A, 3, B), ++B[K & 1 ? V : W]; Rim |= !Mine(A[0], A[1], A[2]) && (F[At(A[0], A[1], A[2])] > 127) != (F[At(B[0], B[1], B[2])] > 127); }
                if (!Rim || Out.Vertices.size() > 65000) continue;
                int S = Shared(Raw[I]), E = Shared(Raw[(I + 1) & 3]), Sd = Pack(P, P.P - P.N, P.Kind, P.Kind, P.Kind, 0), Ed = Pack(Q, Q.P - Q.N, Q.Kind, Q.Kind, Q.Kind, 0);
                for (int V : {S, Sd, E, E, Sd, Ed, S, E, Sd, E, Ed, Sd}) Skirt.push_back((uint16_t)V);
            }
        };
        for (int Z = 0; Z < Side; ++Z) for (int X = 0; X < Side; ++X) { // Четырёхугольник на каждое ребро сетки, которое пересекает поверхность
            int C = X + 1 + Wide * (Z + 1); uint64_t M = Mask[C], Mx = Mask[C + 1], Mz = Mask[C + Wide], My = M >> 1, Range = ((1ull << Side) - 1) << 1; const uint64_t W = Wet[C];
            for (uint64_t E = (M ^ Mx) & Range & (Sea ? (M & W) | (Mx & Wet[C + 1]) : ~0ull); E; E &= E - 1) { int B = std::countr_zero(E), Y = B - 1; Quad(Slot(X, Y - 1, Z - 1), Slot(X, Y, Z - 1), Slot(X, Y, Z), Slot(X, Y - 1, Z), !(M >> B & 1)); }
            for (uint64_t E = (M ^ My) & Range & (Sea ? (M & W) | (My & W >> 1) : ~0ull); E; E &= E - 1) { int B = std::countr_zero(E), Y = B - 1; Quad(Slot(X - 1, Y, Z - 1), Slot(X - 1, Y, Z), Slot(X, Y, Z), Slot(X, Y, Z - 1), !(M >> B & 1)); }
            for (uint64_t E = (M ^ Mz) & Range & (Sea ? (M & W) | (Mz & Wet[C + Wide]) : ~0ull); E; E &= E - 1) { int B = std::countr_zero(E), Y = B - 1; Quad(Slot(X - 1, Y - 1, Z), Slot(X, Y - 1, Z), Slot(X, Y, Z), Slot(X - 1, Y, Z), !(M >> B & 1)); }
        }
    }
};

} // namespace Frozen
