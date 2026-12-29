#pragma once
#include "Materials.hpp"
#include "Shapes.hpp"
#include <cstring>
#include <memory>
#include <unordered_map>
#include <vector>

namespace Frozen {

struct Voxel { // Кубик 4x4x4: твёрдый материал и его доля, доля воды (0..255). В одном кубике могут быть и берег, и вода
    Material Kind = Material::Air; uint8_t Solid = 0, Water = 0;
    bool operator==(const Voxel&) const = default;
    static Voxel Of(Material M, float Share = 1) { uint8_t S = uint8_t(std::clamp(Share, 0.f, 1.f) * 255 + .5f); return !S || M == Material::Air ? Voxel{} : M == Material::Water ? Voxel{Material::Air, 0, S} : Voxel{M, S, 0}; }
};
struct Cell3 { int X = 0, Y = 0, Z = 0; bool operator==(const Cell3&) const = default; Cell3 operator+(Cell3 B) const { return {X + B.X, Y + B.Y, Z + B.Z}; } };
struct Soil { Vec3 N; int Count = 0; Vec3 Point[4]; float Gap[4]; Material Kind = Material::Air; }; // Касание рельефа: нормаль наружу, точки на теле и зазоры

// Рельеф из кубиков, разбитый на куски 32x32x32. Однородный кусок (воздух, толща камня) занимает несколько десятков байт, остальные сжаты по столбцам
class Terrain {
public:
    static constexpr float Cell = 4; static constexpr int Side = 32, Shift = 5, Area = Side * Side, Total = Area * Side;
    struct Dense { uint8_t Kind[Total], Solid[Total], Water[Total]; }; // Распакованный кусок, порядок Y, X, Z: столбец лежит подряд
    struct Run { uint8_t Kind, Solid, Water, More; }; // Одинаковые кубики столбца подряд, More + 1 штук
    struct Chunk {
        Cell3 At; Voxel Fill; std::vector<Run> Runs; std::vector<uint16_t> Start; // Runs пуст - весь кусок равен Fill
        mutable std::unique_ptr<Dense> Open; mutable uint32_t Used = 0; uint32_t Version = 0; bool Changed = false, Wet = false; // Open - распакованная копия для правки и физики, Changed - она новее сжатой
        uint64_t Mask[8] = {}; // По биту на блок 4x4x4: есть ли в нём твёрдое. Пустые блоки лучи и физика перепрыгивают
        bool Plain() const { return !Open && Runs.empty(); }
        bool Hollow(int X, int Y, int Z) const { return !(Mask[(Z & 31) >> 2] >> (((Y & 31) >> 2) * 8 + ((X & 31) >> 2)) & 1); }
        size_t Bytes() const { return sizeof(*this) + Runs.capacity() * sizeof(Run) + Start.capacity() * 2 + (Open ? sizeof(Dense) : 0); }
    };
    uint32_t Version = 0; // Растёт с каждой правкой
    struct Change { uint32_t Version; uint64_t Key; uint8_t Low[3], High[3]; }; // Кусок и изменённая в нём часть
    std::vector<Change> Log; // Какие куски и когда менялись: по нему рендер и сервер находят изменения. Forgot - версия, раньше которой записей уже нет
    uint32_t Forgot = 0;

    static uint64_t Key(Cell3 C) { return (uint64_t(C.X & 0x1FFFFF) << 42) | (uint64_t(C.Y & 0x1FFFFF) << 21) | uint64_t(C.Z & 0x1FFFFF); }
    static Cell3 FromKey(uint64_t K) { auto Sign = [](uint64_t V) { return int(V << 11) >> 11; }; return {Sign(K >> 42 & 0x1FFFFF), Sign(K >> 21 & 0x1FFFFF), Sign(K & 0x1FFFFF)}; }
    static Cell3 ToCell(Vec3 P) { return {(int)std::floor(P.X / Cell), (int)std::floor(P.Y / Cell), (int)std::floor(P.Z / Cell)}; }
    static Cell3 ToChunk(Cell3 C) { return {C.X >> Shift, C.Y >> Shift, C.Z >> Shift}; }
    static int Index(int X, int Y, int Z) { return (Y & 31) + ((X & 31) << 5) + ((Z & 31) << 10); }
    bool Empty() const { return Chunks.empty(); }
    const Chunk* Find(Cell3 C) const { auto It = Chunks.find(Key(C)); return It == Chunks.end() ? nullptr : It->second.get(); }
    const std::unordered_map<uint64_t, std::unique_ptr<Chunk>>& All() const { return Chunks; }

    // ---------- Чтение и запись ----------
    Voxel Get(Cell3 C) const {
        const Chunk* K = Find(ToChunk(C)); if (!K) return {};
        if (K->Open) { int I = Index(C.X, C.Y, C.Z); return {Material(K->Open->Kind[I]), K->Open->Solid[I], K->Open->Water[I]}; }
        if (K->Runs.empty()) return K->Fill;
        int Column = (C.X & 31) + ((C.Z & 31) << 5), Y = C.Y & 31, At = K->Start[Column];
        while (Y > K->Runs[At].More) Y -= K->Runs[At++].More + 1;
        const Run& R = K->Runs[At]; return {Material(R.Kind), R.Solid, R.Water};
    }
    void Set(Cell3 C, Voxel V) { Edit(C, C, [&](Cell3, Voxel&) { return V; }); }
    void Read(Cell3 Low, Cell3 Size, Voxel* Out) const { // Порядок в Out: X быстрее всех, потом Y, потом Z
        Each(Low, Low + Cell3{Size.X - 1, Size.Y - 1, Size.Z - 1}, [&](const Chunk* K, Cell3 C, int Y0, int Y1) {
            Voxel Line[Side]; Unpack(K, (C.X & 31) + ((C.Z & 31) << 5), Line);
            for (int Y = Y0; Y <= Y1; ++Y) Out[(C.X - Low.X) + size_t(Size.X) * ((Y - Low.Y) + size_t(Size.Y) * (C.Z - Low.Z))] = Line[Y & 31];
        });
    }
    void Write(Cell3 Low, Cell3 Size, const Voxel* In) { Edit(Low, Low + Cell3{Size.X - 1, Size.Y - 1, Size.Z - 1}, [&](Cell3 C, Voxel&) { return In[(C.X - Low.X) + size_t(Size.X) * ((C.Y - Low.Y) + size_t(Size.Y) * (C.Z - Low.Z))]; }); }
    template <class Fn> void Edit(Cell3 Low, Cell3 High, Fn&& Do) { Edit(Low, High, Do, [](Cell3) { return false; }); }
    template <class Fn, class Wh> void Edit(Cell3 Low, Cell3 High, Fn&& Do, Wh&& Whole) { // Do(клетка, старое) -> новое
        ++Clock;
        for (int Cz = Low.Z >> Shift; Cz <= High.Z >> Shift; ++Cz) for (int Cy = Low.Y >> Shift; Cy <= High.Y >> Shift; ++Cy) for (int Cx = Low.X >> Shift; Cx <= High.X >> Shift; ++Cx) {
            if (Cell3 At{Cx, Cy, Cz}; Whole(At)) continue; // Кусок заполнен одним действием
            Chunk* K = nullptr; bool Any = false; Cell3 A{31, 31, 31}, B; Voxel Base; if (auto It = Chunks.find(Key({Cx, Cy, Cz})); It != Chunks.end()) K = It->second.get(), Base = K->Fill;
            if (K && !K->Plain()) Unfold(*K);
            for (int Z = std::max(Low.Z, Cz << Shift); Z <= std::min(High.Z, (Cz << Shift) + 31); ++Z) for (int X = std::max(Low.X, Cx << Shift); X <= std::min(High.X, (Cx << Shift) + 31); ++X) for (int Y = std::max(Low.Y, Cy << Shift); Y <= std::min(High.Y, (Cy << Shift) + 31); ++Y) {
                int I = Index(X, Y, Z); Voxel Old = K && K->Open ? Voxel{Material(K->Open->Kind[I]), K->Open->Solid[I], K->Open->Water[I]} : Base, New = Do(Cell3{X, Y, Z}, Old);
                if (!New.Solid) New.Kind = Material::Air;
                if (New == Old) continue;
                if (!K) K = &Make({Cx, Cy, Cz});
                if (!K->Open) Unfold(*K);
                K->Open->Kind[I] = (uint8_t)New.Kind, K->Open->Solid[I] = New.Solid, K->Open->Water[I] = New.Water, Any = true; int Ix = X & 31, Iy = Y & 31, Iz = Z & 31; A = {std::min(A.X, Ix), std::min(A.Y, Iy), std::min(A.Z, Iz)}, B = {std::max(B.X, Ix), std::max(B.Y, Iy), std::max(B.Z, Iz)};
            }
            if (Any) K->Changed = true, Touch(*K, A, B);
        }
        if (Clock % 16 == 0) Trim();
    }
    // Заполнить фигуру. Воздух выкапывает, вода заливает только пустое место, твёрдый материал ложится поверх
    void Fill(Shape Kind, const Frame& Pose, Vec3 Size, Material What) {
        Mat3 R = Pose.Rotation.ToMatrix(); Vec3 H = Size / 2, E; if (Kind == Shape::Sphere) H = {H.X, H.X, H.X};
        E = Vec3{std::fabs(R.A.X), std::fabs(R.A.Y), std::fabs(R.A.Z)} * H.X + Vec3{std::fabs(R.B.X), std::fabs(R.B.Y), std::fabs(R.B.Z)} * H.Y + Vec3{std::fabs(R.C.X), std::fabs(R.C.Y), std::fabs(R.C.Z)} * H.Z + Vec3{2, 2, 2};
        Vec3 Slope = Normalize({0, H.Z, -H.Y}); // Наклонная грань клина: спереди (-Z) низко, сзади высоко
        auto Far = [&](Vec3 P) { // Расстояние до поверхности фигуры, внутри - отрицательное
            P = R.ToLocal(P - Pose.Position); Vec3 Q{std::fabs(P.X) - H.X, std::fabs(P.Y) - H.Y, std::fabs(P.Z) - H.Z}; float D;
            if (Kind == Shape::Sphere) D = Length(P) - H.X;
            else if (Kind == Shape::Cylinder) D = std::max(std::sqrt(P.X * P.X + P.Z * P.Z) - H.X, Q.Y);
            else D = std::max({Q.X, Q.Y, Q.Z});
            return Kind == Shape::Wedge ? std::max(D, Dot(P, Slope)) : D;
        };
        Edit(ToCell(Pose.Position - E), ToCell(Pose.Position + E), [&](Cell3 C, Voxel& Old) {
            float S = std::clamp(.5f - Far(Vec3{C.X + .5f, C.Y + .5f, C.Z + .5f} * Cell) / Cell, 0.f, 1.f); return S <= 0 ? Old : Lay(Old, What, uint8_t(S * 255 + .5f));
        }, [&](Cell3 At) { // Фигуры выпуклые: если внутри все 8 углов куска, внутри и он весь
            if (What == Material::Water) { const Chunk* K = Find(At); if (K && !(K->Plain() && !K->Fill.Solid)) return false; }
            for (int I = 0; I < 8; ++I) if (Far(Vec3{float(At.X + (I & 1)), float(At.Y + (I >> 1 & 1)), float(At.Z + (I >> 2))} * (Cell * Side)) > -Cell / 2) return false;
            if (What == Material::Air) { Drop(At); return true; }
            Chunk& K = Make(At); K.Open = nullptr, K.Changed = false, K.Runs.clear(), K.Start.clear(), K.Fill = Voxel::Of(What), Describe(K), Touch(K); return true;
        });
    }
    static Voxel Lay(Voxel Old, Material What, uint8_t Share) { // Добавить материал в кубик
        if (What == Material::Air) { uint8_t Left = 255 - Share; return {Old.Kind, std::min(Old.Solid, Left), std::min(Old.Water, Left)}; }
        if (What == Material::Water) return Old.Solid > 250 ? Old : Voxel{Old.Kind, Old.Solid, std::max(Old.Water, Share)};
        uint8_t S = std::max(Old.Solid, Share); return {Share >= Old.Solid || Share > 127 ? What : Old.Kind, S, S > 250 ? uint8_t(0) : Old.Water};
    }
    void Replace(Vec3 Low, Vec3 High, Material From, Material To) { Edit(ToCell(Low), ToCell(High), [&](Cell3, Voxel& V) { return From == Material::Water ? (V.Water ? Lay({V.Kind, V.Solid, 0}, To, V.Water) : V) : V.Kind == From ? Lay({Material::Air, 0, V.Water}, To, V.Solid) : V; }); }
    void Grow(Vec3 Center, Vec3 Size, uint32_t Seed, float Sea = 0) { // Остров с горами, пляжами и озёрами: готовый мир одним вызовом. Size.Y - высота самых больших гор, Sea - уровень воды
        auto Dice = [&](int X, int Y) { uint32_t H = uint32_t(X) * 374761393u + uint32_t(Y) * 668265263u + Seed * 2246822519u; H = (H ^ H >> 13) * 1274126177u; return float((H ^ H >> 16) & 0xFFFF) / 65535.f; };
        auto Noise = [&](float X, float Y) { int Ix = (int)std::floor(X), Iy = (int)std::floor(Y); float U = X - Ix, V = Y - Iy; U = U * U * (3 - 2 * U), V = V * V * (3 - 2 * V); float A = Dice(Ix, Iy), B = Dice(Ix + 1, Iy), C = Dice(Ix, Iy + 1), D = Dice(Ix + 1, Iy + 1); return A + (B - A) * U + (C + (D - C) * U - A - (B - A) * U) * V; };
        auto Height = [&](float X, float Z) { float U = X / 260, V = Z / 260, H = 0, W = 1, S = 0; for (int I = 0; I < 5; ++I, U = U * 2.03f + 17, V = V * 2.03f + 31, W *= .5f) H += Noise(U, V) * W, S += W; H /= S; float Dx = X / (Size.X / 2), Dz = Z / (Size.Z / 2), Edge = std::clamp((1 - std::max(std::fabs(Dx), std::fabs(Dz))) * 5, 0.f, 1.f), M = std::clamp((H - .5f) * 4, 0.f, 1.f); return Sea - 26 + Edge * (26 + (H - .33f) * 60 + M * M * M * Size.Y); }; // Края уходят под воду, середина поднимается в горы
        const int N = 32, X0 = (int)std::floor((Center.X - Size.X / 2) / Cell), Z0 = (int)std::floor((Center.Z - Size.Z / 2) / Cell), Nx = std::max(1, int(Size.X / Cell)), Nz = std::max(1, int(Size.Z / Cell)), Y0 = (int)std::floor((Sea - 40) / Cell), Ny = int((Size.Y + 110) / Cell); std::vector<Voxel> V; std::vector<float> H((N + 2) * (N + 2));
        for (int Bz = 0; Bz < Nz; Bz += N) for (int Bx = 0; Bx < Nx; Bx += N) {
            int Sx = std::min(N, Nx - Bx), Sz = std::min(N, Nz - Bz); for (int Z = -1; Z <= Sz; ++Z) for (int X = -1; X <= Sx; ++X) H[(X + 1) + (N + 2) * (Z + 1)] = Height((X0 + Bx + X + .5f) * Cell - Center.X, (Z0 + Bz + Z + .5f) * Cell - Center.Z); V.assign(size_t(Sx) * Ny * Sz, {});
            for (int Z = 0; Z < Sz; ++Z) for (int X = 0; X < Sx; ++X) { const float* C = &H[(X + 1) + (N + 2) * (Z + 1)]; float Top = C[0], Steep = std::max(std::fabs(C[1] - C[-1]), std::fabs(C[N + 2] - C[-N - 2])) / (2 * Cell); Material Skin = Top < Sea + 3 ? Material::Sand : Steep > 1.1f ? Material::Rock : Top > Sea + Size.Y * .75f ? Material::Snow : Steep > .75f ? Material::Slate : Noise(X * .1f + Bx, Z * .1f + Bz) > .82f ? Material::LeafyGrass : Material::Grass;
                for (int Y = 0; Y < Ny; ++Y) { float Low = (Y0 + Y) * Cell, S = std::clamp((Top - Low) / Cell, 0.f, 1.f); Voxel Q = Voxel::Of(Top - Low > 14 ? Material::Rock : Top - Low > 7 && Skin != Material::Sand ? Material::Ground : Skin, S); if (Low < Sea && Q.Solid < 250) Q.Water = uint8_t(std::clamp((Sea - Low) / Cell, 0.f, 1.f) * 255); V[X + size_t(Sx) * (Y + size_t(Ny) * Z)] = Q; } }
            Write({X0 + Bx, Y0, Z0 + Bz}, {Sx, Ny, Sz}, V.data());
        }
    }
    void Clear() { std::vector<Cell3> All; for (auto& [K, C] : Chunks) All.push_back(C->At); for (Cell3 C : All) Drop(C); }

    // ---------- Сжатый вид куска: для сети и сохранения ----------
    std::vector<uint8_t> Pack(Cell3 At) const { // Пустой результат - кусок из воздуха
        std::vector<uint8_t> Out; const Chunk* K = Find(At); if (!K) return Out;
        if (K->Changed) Press(const_cast<Chunk&>(*K));
        auto Put = [&](Voxel V, int More) { Out.push_back(uint8_t((int)V.Kind | (V.Water ? 64 : 0) | (V.Solid == 255 || !V.Solid ? 0 : 128))), Out.push_back(uint8_t(More)); if (Out[Out.size() - 2] & 128) Out.push_back(V.Solid); if (V.Water) Out.push_back(V.Water); };
        if (K->Runs.empty()) { Put(K->Fill, 32); return Out; }
        for (int C = 0; C < Area; ++C) { // Столбец, равный соседнему, - один байт
            int A = K->Start[C], B = K->Start[C + 1], P = C ? K->Start[C - 1] : 0; bool Same = C && B - A == A - P && !std::memcmp(&K->Runs[A], &K->Runs[P], size_t(B - A) * sizeof(Run));
            if (Same) { if (int L = (int)Out.size() - 1; Out.size() > 1 && Out[L - 1] == 63 && Out[L] < 255 && Repeats) ++Out[L]; else Out.push_back(63), Out.push_back(0); Repeats = true; continue; }
            Repeats = false; for (int I = A; I < B; ++I) { const Run& R = K->Runs[I]; Put({Material(R.Kind), R.Solid, R.Water}, R.More); }
        }
        return Out;
    }
    bool Unpack(Cell3 At, const uint8_t* In, size_t Size) { // false - данные повреждены
        if (!Size) { Drop(At); return true; }
        size_t I = 0; std::vector<Run> Runs; std::vector<uint16_t> Start{0};
        auto Next = [&](Run& R) {
            if (I + 2 > Size) return false;
            uint8_t F = In[I++]; R = {uint8_t(F & 63), 255, 0, In[I++]}; if (R.Kind >= (int)Material::Count) return false;
            if (F & 128) { if (I >= Size) return false; R.Solid = In[I++]; } else if (!R.Kind) R.Solid = 0;
            if (F & 64) { if (I >= Size) return false; R.Water = In[I++]; }
            return true;
        };
        Run R; if (!(In[0] == 63) && Size >= 2 && In[1] == 32) { if (!Next(R) || I != Size) return false; Chunk& K = Make(At); K.Open = nullptr, K.Changed = false, K.Runs.clear(), K.Start.clear(), K.Fill = {Material(R.Kind), R.Solid, R.Water}, Describe(K), Touch(K); return true; }
        while (I < Size && Start.size() <= Area) {
            if (In[I] == 63) { // Повтор предыдущего столбца
                if (I + 2 > Size || Start.size() < 2) return false;
                int N = In[I + 1] + 1, A = Start[Start.size() - 2], B = Start.back(); I += 2; if (Start.size() + N > Area + 1) return false;
                for (int J = 0; J < N; ++J) { for (int L = A; L < B; ++L) Runs.push_back(Run(Runs[L])); Start.push_back((uint16_t)Runs.size()); }
                continue;
            }
            for (int Y = 0; Y < Side;) { if (!Next(R)) return false; Y += R.More + 1; if (Y > Side) return false; Runs.push_back(R); }
            Start.push_back((uint16_t)Runs.size());
        }
        if (I != Size || Start.size() != Area + 1) return false;
        Chunk& K = Make(At); K.Open = nullptr, K.Changed = false, K.Runs = std::move(Runs), K.Start = std::move(Start), Describe(K), Touch(K); return true;
    }

    // ---------- Для физики ----------
    void Warm(Vec3 Low, Vec3 High) { // Распаковать куски, рядом с которыми есть подвижные тела. Вызывается до параллельной части
        Cell3 A = ToChunk(ToCell(Low - Vec3{Cell, Cell, Cell})), B = ToChunk(ToCell(High + Vec3{Cell, Cell, Cell}));
        for (int Z = A.Z; Z <= B.Z; ++Z) for (int Y = A.Y; Y <= B.Y; ++Y) for (int X = A.X; X <= B.X; ++X) if (Chunk* K = const_cast<Chunk*>(Find({X, Y, Z}))) { if (!K->Plain()) Unfold(*K); K->Used = Clock; }
    }
    void Rest() { if (++Clock % 32 == 0) Trim(); } // Раз в шаг: убрать лишние распакованные куски
    struct Reader { // Быстрое чтение соседних кубиков
        const Terrain& T; Cell3 Last{1 << 30, 0, 0}; const Chunk* K = nullptr;
        const Chunk* Seek(int X, int Y, int Z) { Cell3 C{X >> Shift, Y >> Shift, Z >> Shift}; if (!(C == Last)) Last = C, K = T.Find(C); return K; }
        float Solid(int X, int Y, int Z) { const Chunk* C = Seek(X, Y, Z); return !C ? 0 : C->Open ? C->Open->Solid[Index(X, Y, Z)] : C->Runs.empty() ? C->Fill.Solid : T.Get({X, Y, Z}).Solid; }
        float Water(int X, int Y, int Z) { const Chunk* C = Seek(X, Y, Z); return !C ? 0 : C->Open ? C->Open->Water[Index(X, Y, Z)] : C->Runs.empty() ? C->Fill.Water : T.Get({X, Y, Z}).Water; }
        float Density(Vec3 P, Vec3& Slope) { // Плотность от 0 до 1 между центрами кубиков и её наклон на единицу длины. Поверхность там, где 0.5
            P = P / Cell - Vec3{.5f, .5f, .5f}; int X = (int)std::floor(P.X), Y = (int)std::floor(P.Y), Z = (int)std::floor(P.Z); float U = P.X - X, V = P.Y - Y, W = P.Z - Z, D[8];
            for (int I = 0; I < 8; ++I) D[I] = Solid(X + (I & 1), Y + (I >> 1 & 1), Z + (I >> 2)) * (1 / 255.f);
            auto Mix = [](float A, float B, float T) { return A + (B - A) * T; };
            float A = Mix(D[0], D[1], U), B = Mix(D[2], D[3], U), C = Mix(D[4], D[5], U), E = Mix(D[6], D[7], U);
            Slope.X = Mix(Mix(D[1] - D[0], D[3] - D[2], V), Mix(D[5] - D[4], D[7] - D[6], V), W) / Cell;
            Slope.Y = Mix(B - A, E - C, W) / Cell, Slope.Z = (Mix(C, E, V) - Mix(A, B, V)) / Cell;
            return Mix(Mix(A, B, V), Mix(C, E, V), W);
        }
    };
    bool Near(Vec3 Low, Vec3 High) const { // Может ли коробка касаться твёрдого
        Cell3 A = ToCell(Low - Vec3{Cell, Cell, Cell} / 2), B = ToCell(High + Vec3{Cell, Cell, Cell} / 2); Reader R{*this};
        if ((B.X - A.X + 1) * (B.Y - A.Y + 1) * (B.Z - A.Z + 1) > 4096) return true;
        for (int Z = A.Z; Z <= B.Z; ++Z) for (int X = A.X; X <= B.X; ++X) for (int Y = A.Y; Y <= B.Y; ++Y) {
            const Chunk* C = R.Seek(X, Y, Z); if (!C || (C->Plain() && !C->Fill.Solid)) { Y |= Side - 1; continue; } // Кусок без твёрдого пропускаем целиком
            if (C->Hollow(X, Y, Z)) { Y |= 3; continue; }
            if (R.Solid(X, Y, Z) > 0) return true;
        }
        return false;
    }
    int Press(const Geometry* Form, float Ball, const Mat3& Basis, Vec3 Place, Vec3 Move, float Margin, Soil* Out) const { // Касания тела с рельефом: до 3 площадок по 4 точки. Ball - радиус, если это шар
        struct Hit { Vec3 P, N; float Gap; } Hits[80]; int Count = 0; Reader R{*this}; float Deepest = 1e30f;
        auto Probe = [&](Vec3 P, float Radius) {
            if (Count >= 80) return;
            Vec3 G; float D = R.Density(P, G) - .5f, L = Length(G);
            if (L < .02f) { // Ровная толща или пустота
                if (D <= 0) return;
                float Up = 0; for (Cell3 C = ToCell(P); Up < 64 && R.Solid(C.X, C.Y, C.Z) > 127; ++C.Y) Up += Cell; // Глубоко внутри: выталкиваем вверх
                Hits[Count++] = {P, {0, 1, 0}, -Up}, Deepest = std::min(Deepest, -Up); return;
            }
            Vec3 N = G * (-1 / L); float Gap = std::clamp(-D / L, -Cell, Cell) - Radius;
            if (Gap <= Margin) Hits[Count++] = {P - N * Radius, N, Gap}, Deepest = std::min(Deepest, Gap);
        };
        if (!Form) Probe(Place, Ball);
        else {
            const Hull& H = Form->Base; for (int I = 0; I < Form->Points; ++I) Probe(Place + Basis * Form->Point(I), 0);
            for (int F = 0; F < Form->Faces; ++F) { // Большие грани проверяем и внутри: бугор может упереться в середину
                Vec3 C; int N = H.Start[F + 1] - H.Start[F]; float Far = 0; for (int I = H.Start[F]; I < H.Start[F + 1]; ++I) C += Form->Point(H.Index[I]); C *= 1.f / N;
                for (int I = H.Start[F]; I < H.Start[F + 1]; ++I) Far = std::max(Far, Length(Form->Point(H.Index[I]) - C));
                if (Far < Cell * .75f) continue;
                Probe(Place + Basis * C, 0); int Steps = std::min(int(Far / Cell), 3);
                for (int I = H.Start[F]; I < H.Start[F + 1]; ++I) for (int S = 1; S <= Steps; ++S) { Vec3 A = Form->Point(H.Index[I]), B = Form->Point(H.Index[I + 1 < H.Start[F + 1] ? I + 1 : H.Start[F]]); float T = S / (Steps + 1.f); Probe(Place + Basis * (C + (A - C) * T), 0), Probe(Place + Basis * (C + ((A + B) / 2 - C) * T), 0); }
            }
        }
        if (float L = Length(Move); L > Cell * .4f) { // Быстрое тело: заранее ставим плоскость там, где его центр встретит рельеф
            float D = L; Vec3 N; Material M; if (RayCast(Place, Move / L, D, N, M)) {
                Vec3 At = Place + Move * (D / L); float Reach = Ball; if (Form) for (int I = 0; I < Form->Points; ++I) Reach = std::max(Reach, -Dot(Basis * Form->Point(I), N));
                if (float Gap = Dot(Place - At, N) - Reach; Gap > Margin * .25f && Count < 80) Hits[Count++] = {Place - N * Reach, N, Gap};
            }
        }
        int Sets = 0; bool Taken[80] = {};
        for (; Sets < 3; ++Sets) {
            int Top = -1; for (int I = 0; I < Count; ++I) if (!Taken[I] && (Top < 0 || Hits[I].Gap < Hits[Top].Gap)) Top = I;
            if (Top < 0) break;
            Soil& S = Out[Sets]; S = {}; Vec3 N; int List[80], Size = 0; // Собираем точки с близкой нормалью
            for (int I = 0; I < Count; ++I) if (!Taken[I] && Dot(Hits[I].N, Hits[Top].N) > .85f) Taken[I] = true, List[Size++] = I, N += Hits[I].N * (Hits[I].Gap < Hits[Top].Gap + .2f * Cell ? 1.f : .05f);
            S.N = N = Normalize(N); int Pick[4] = {Top}, Chosen = 1; Vec3 A = Hits[Top].P;
            auto Best = [&](auto Score) { int B = -1; float High = .05f; for (int K = 0; K < Size; ++K) if (float V = Score(Hits[List[K]].P - A) - std::max(Hits[List[K]].Gap - Hits[Top].Gap, 0.f) * 4; V > High) High = V, B = List[K]; if (B >= 0) Pick[Chosen++] = B; return B; }; // Крайние точки вдоль поверхности, из близких - та, что глубже
            if (int B = Best([&](Vec3 P) { return Length(P - N * Dot(P, N)); }); B >= 0) { Vec3 T = Normalize(Cross(Hits[B].P - A, N)); Best([&](Vec3 P) { return Dot(P, T); }), Best([&](Vec3 P) { return -Dot(P, T); }); }
            for (int K = 0; K < Chosen; ++K) S.Point[K] = Hits[Pick[K]].P, S.Gap[K] = Hits[Pick[K]].Gap;
            S.Count = Chosen; Cell3 C = ToCell(A - N * std::max(Hits[Top].Gap, 0.f) - N * (Cell / 2)); S.Kind = Get(C).Kind;
        }
        return Sets;
    }
    float Depth(Vec3 P) const { // На сколько точка под водой (меньше 0 - над ней, -1e9 - воды рядом нет)
        Cell3 C = ToCell(P); Reader R{*this}; float W = R.Water(C.X, C.Y, C.Z);
        if (W <= 0) { --C.Y; W = R.Water(C.X, C.Y, C.Z); if (W <= 0) return -1e9f; }
        for (int I = 0; I < 16; ++I) { float Above = R.Water(C.X, C.Y + 1, C.Z); if (Above <= 0) break; W = Above, ++C.Y; }
        return (C.Y + W / 255) * Cell - P.Y;
    }
    bool RayCast(Vec3 From, Vec3 Dir, float& Distance, Vec3& N, Material& Kind, bool Liquid = false) const { // Луч до поверхности рельефа. Liquid - останавливаться и на воде
        if (Chunks.empty()) return false;
        Reader R{*this}; float T = 0, Step = Cell * .75f; Vec3 G; float Was = R.Density(From, G); if (Was > .5f) return false; // Начали внутри
        while (T < Distance) {
            Vec3 P = From + Dir * T; Cell3 C = ToCell(P); const Chunk* K = R.Seek(C.X, C.Y, C.Z);
            if (!K || (K->Plain() && !K->Fill.Solid && !(Liquid && K->Fill.Water))) { // Пустой кусок перепрыгиваем, не доходя полкубика до края
                float Far = 1e30f; const float *F = &P.X, *D = &Dir.X; const int At[3] = {C.X >> Shift, C.Y >> Shift, C.Z >> Shift};
                for (int I = 0; I < 3; ++I) if (std::fabs(D[I]) > 1e-9f) Far = std::min(Far, ((At[I] + (D[I] > 0)) * Cell * Side - F[I]) / D[I]);
                if (Far > Cell) { T += Far - Cell * .75f, Was = 0; continue; }
            } else if (K->Hollow(C.X, C.Y, C.Z) && !(Liquid && K->Wet)) {
                float Far = 1e30f; const float *F = &P.X, *D = &Dir.X; const int At[3] = {C.X >> 2, C.Y >> 2, C.Z >> 2};
                for (int I = 0; I < 3; ++I) if (std::fabs(D[I]) > 1e-9f) Far = std::min(Far, ((At[I] + (D[I] > 0)) * Cell * 4 - F[I]) / D[I]);
                if (Far > Cell) { T += Far - Cell * .75f, Was = 0; continue; }
            }
            if (Liquid && Depth(P) > 0) { Distance = T, N = {0, 1, 0}, Kind = Material::Water; return true; }
            float Next = std::min(T + Step, Distance), Now = R.Density(From + Dir * Next, G);
            if (Now > .5f && Was <= .5f) {
                float A = T, B = Next; for (int I = 0; I < 10; ++I) { float M = (A + B) / 2; (R.Density(From + Dir * M, G) > .5f ? B : A) = M; }
                Vec3 At = From + Dir * B; R.Density(At, G), N = Normalize(-G), Distance = B, Kind = Get(ToCell(At - N * (Cell / 2))).Kind; if (Kind == Material::Air) Kind = Get(ToCell(At)).Kind;
                return true;
            }
            if (Next >= Distance) break;
            T = Next, Was = Now;
        }
        return false;
    }
    // Столбец целиком: 32 кубика
    void Unpack(const Chunk* K, int Column, Voxel* Out) const {
        if (!K) { std::fill_n(Out, Side, Voxel{}); return; }
        if (K->Open) { int I = Column << 5; for (int Y = 0; Y < Side; ++Y) Out[Y] = {Material(K->Open->Kind[I + Y]), K->Open->Solid[I + Y], K->Open->Water[I + Y]}; return; }
        if (K->Runs.empty()) { std::fill_n(Out, Side, K->Fill); return; }
        for (int I = K->Start[Column], Y = 0; I < K->Start[Column + 1]; ++I) { const Run& R = K->Runs[I]; std::fill_n(Out + Y, R.More + 1, Voxel{Material(R.Kind), R.Solid, R.Water}), Y += R.More + 1; }
    }
    size_t Bytes() const { size_t S = Chunks.bucket_count() * 8 + Log.capacity() * 16; for (auto& [K, C] : Chunks) S += C->Bytes() + 32; return S; }

private:
    std::unordered_map<uint64_t, std::unique_ptr<Chunk>> Chunks; uint32_t Clock = 0; mutable bool Repeats = false;
    Chunk& Make(Cell3 At) { auto& P = Chunks[Key(At)]; if (!P) P = std::make_unique<Chunk>(), P->At = At; return *P; }
    void Note(Cell3 At, Cell3 A, Cell3 B) {
        Change C{++Version, Key(At), {(uint8_t)A.X, (uint8_t)A.Y, (uint8_t)A.Z}, {(uint8_t)B.X, (uint8_t)B.Y, (uint8_t)B.Z}};
        if (!Log.empty() && Log.back().Key == C.Key) for (int I = 0; I < 3; ++I) C.Low[I] = std::min(C.Low[I], Log.back().Low[I]), C.High[I] = std::max(C.High[I], Log.back().High[I]);
        if (!Log.empty() && Log.back().Key == C.Key) Log.back() = C; else Log.push_back(C);
        if (Log.size() > 65536) Forgot = Log[32767].Version, Log.erase(Log.begin(), Log.begin() + 32768);
    }
    void Touch(Chunk& K, Cell3 A = {}, Cell3 B = {31, 31, 31}) { if (K.Open) Describe(K); Note(K.At, A, B), K.Version = Version, K.Used = Clock; }
    void Drop(Cell3 At) { if (auto It = Chunks.find(Key(At)); It != Chunks.end()) Chunks.erase(It), Note(At, {}, {31, 31, 31}); }
    template <class Fn> void Each(Cell3 Low, Cell3 High, Fn&& Do) const { // По столбцам: Do(кусок, клетка, от Y, до Y)
        for (int Z = Low.Z; Z <= High.Z; ++Z) for (int Cy = Low.Y >> Shift; Cy <= High.Y >> Shift; ++Cy) for (int X = Low.X, Last = 1 << 30; X <= High.X; ++X) {
            static thread_local const Chunk* K; if (X >> Shift != Last) Last = X >> Shift, K = Find({X >> Shift, Cy, Z >> Shift});
            Do(K, Cell3{X, 0, Z}, std::max(Low.Y, Cy << Shift), std::min(High.Y, (Cy << Shift) + 31));
        }
    }
    void Unfold(Chunk& K) const {
        K.Used = Clock; if (K.Open) return;
        auto D = std::make_unique<Dense>(); Voxel Line[Side];
        for (int C = 0; C < Area; ++C) { Unpack(&K, C, Line); for (int Y = 0; Y < Side; ++Y) D->Kind[(C << 5) + Y] = (uint8_t)Line[Y].Kind, D->Solid[(C << 5) + Y] = Line[Y].Solid, D->Water[(C << 5) + Y] = Line[Y].Water; }
        K.Open = std::move(D), K.Changed = false;
    }
    static void Describe(Chunk& K) { // Есть ли вода и какие блоки 4x4x4 не пусты
        std::fill_n(K.Mask, 8, K.Plain() && K.Fill.Solid ? ~0ull : 0ull), K.Wet = K.Plain() && K.Fill.Water;
        if (K.Open) for (int C = 0; C < Area; ++C) { uint32_t S[8]; uint64_t W[4]; std::memcpy(S, &K.Open->Solid[C << 5], 32), std::memcpy(W, &K.Open->Water[C << 5], 32); K.Wet |= (W[0] | W[1] | W[2] | W[3]) != 0; for (int B = 0; B < 8; ++B) if (S[B]) K.Mask[C >> 7] |= 1ull << (B * 8 + ((C & 31) >> 2)); }
        else for (int C = 0; C + 1 < (int)K.Start.size(); ++C) for (int I = K.Start[C], Y = 0; I < K.Start[C + 1]; Y += K.Runs[I++].More + 1) { const Run& R = K.Runs[I]; K.Wet |= R.Water > 0; if (R.Solid) for (int B = Y >> 2; B <= (Y + R.More) >> 2; ++B) K.Mask[C >> 7] |= 1ull << (B * 8 + ((C & 31) >> 2)); }
    }
    static void Press(Chunk& K) { // Сжать распакованную копию по столбцам
        const Dense& D = *K.Open; K.Runs.clear(), K.Start.assign(1, 0); bool Flat = true;
        for (int C = 0; C < Area; ++C) {
            size_t First = K.Runs.size();
            for (int I = C << 5, E = I + Side; I < E; ++I) {
                Run R{D.Kind[I], D.Solid[I], D.Water[I], 0};
                if (K.Runs.size() > First && K.Runs.back().Kind == R.Kind && K.Runs.back().Solid == R.Solid && K.Runs.back().Water == R.Water) ++K.Runs.back().More; else K.Runs.push_back(R);
            }
            K.Start.push_back((uint16_t)K.Runs.size()), Flat &= K.Runs.size() == First + 1 && !std::memcmp(&K.Runs.back(), &K.Runs[0], 4);
        }
        if (Flat) K.Fill = {Material(K.Runs[0].Kind), K.Runs[0].Solid, K.Runs[0].Water}, K.Runs.clear(), K.Start.clear();
        K.Runs.shrink_to_fit(), K.Start.shrink_to_fit(), K.Changed = false;
    }
    void Trim() { // Держим распакованными только недавно нужные куски
        for (auto It = Chunks.begin(); It != Chunks.end();) {
            Chunk& K = *It->second; if (!K.Open || Clock - K.Used < 32) { ++It; continue; }
            if (K.Changed) Press(K);
            K.Open = nullptr; if (K.Runs.empty() && K.Fill == Voxel{}) It = Chunks.erase(It); else ++It; // Кусок из воздуха не храним
        }
    }
};

} // namespace Frozen
