#pragma once
#include "Simd.hpp"
#include <algorithm>
#include <bit>
#include <vector>

namespace Frozen {

// Габариты неподвижных и спящих тел. У узла 8 детей, они проверяются все сразу; дети узла J - узлы J*8..J*8+7 уровнем ниже, поэтому ссылки не нужны.
// Новые и очень большие тела лежат в хвосте, который просматривается подряд
class Tree {
public:
    void Put(int Id, Vec3 Low, Vec3 High) { Append(Id, Low, High), Tidy(64 + Packed / 4); } // Хвост не длиннее четверти дерева, так что добавление в среднем дёшево
    void Drop(int Id) {
        int Place = Where[Id], Last = (int)Items.size() - 1; Where[Id] = -1;
        if (Place < Packed) { Items[Place] = -1, ++Holes, Wipe(Place); return; }
        if (Place < Last) { Node& N = Leaves[Last / 8]; int K = Last % 8; Write(Leaves[Place / 8], Place % 8, {N.Low[0][K], N.Low[1][K], N.Low[2][K]}, {N.High[0][K], N.High[1][K], N.High[2][K]}), Items[Place] = Items[Last], Where[Items[Place]] = Place; }
        Items.pop_back(), Wipe(Last), Large = std::min(Large, Last - Packed);
        if (Last % 8 == 0) Leaves.pop_back();
    }
    void Move(int Id, Vec3 Low, Vec3 High) { // Предкам только расширяем габариты; когда таких расширений много, дерево перестроится
        int Place = Where[Id], K = Place; Write(Leaves[Place / 8], Place % 8, Low, High);
        if (Place >= Packed) return;
        bool Grown = false;
        for (int From : Level) {
            K /= 8; Node& N = Nodes[From + K / 8]; int I = K % 8; Vec3 A{N.Low[0][I], N.Low[1][I], N.Low[2][I]}, B{N.High[0][I], N.High[1][I], N.High[2][I]}, C = Min(A, Low), D = Max(B, High);
            if (C == A && D == B) break;
            Write(N, I, C, D), Grown = true;
        }
        if (Grown) ++Worn;
    }
    int Size() const { return (int)Items.size(); }
    size_t Bytes() const { return (Leaves.capacity() + Nodes.capacity()) * sizeof(Node) + (Items.capacity() + Where.capacity() + Level.capacity()) * 4; }
    void Clear() { *this = {}; }
    void Tidy() { Tidy(32 + Packed / 8); }
    void Tidy(int Limit) { // Перестраиваем, когда хвост вырос или дерево опустело
        int Count = (int)Items.size();
        if (Count - Packed - Large <= Limit && Holes <= Packed / 2 && Worn <= 64 + Packed * 2) return;
        struct Entry { uint32_t Code; int Id; Vec3 Low, High; };
        std::vector<Entry> All; Vec3 A{1e30f, 1e30f, 1e30f}, B = -A; float Mean = 0;
        for (int I = 0; I < Count; ++I) if (Items[I] >= 0) {
            const Node& N = Leaves[I / 8]; int K = I % 8; Entry E{0, Items[I], {N.Low[0][K], N.Low[1][K], N.Low[2][K]}, {N.High[0][K], N.High[1][K], N.High[2][K]}};
            Vec3 M = E.Low + E.High; A = Min(A, M), B = Max(B, M), Mean += Extent(E.Low, E.High), All.push_back(E);
        }
        Vec3 Scale = Inverse(Max(B - A, {1e-6f, 1e-6f, 1e-6f})) * 1023.f; Mean *= 8.f / std::max<size_t>(All.size(), 1);
        auto Part = [](float V) { uint32_t X = (uint32_t)V; X = (X | X << 16) & 0x30000FF, X = (X | X << 8) & 0x300F00F, X = (X | X << 4) & 0x30C30C3; return (X | X << 2) & 0x9249249; };
        for (Entry& E : All) { Vec3 M = (E.Low + E.High - A) * Scale; E.Code = Extent(E.Low, E.High) > Mean ? ~0u : Part(M.X) | Part(M.Z) << 1 | Part(M.Y) << 2; } // Код Мортона: соседи в пространстве - соседи в списке
        std::sort(All.begin(), All.end(), [](auto& X, auto& Y) { return X.Code != Y.Code ? X.Code < Y.Code : X.Id < Y.Id; });
        int Big = (int)std::count_if(All.begin(), All.end(), [](auto& E) { return E.Code == ~0u; }), Small = (int)All.size() - Big;
        Leaves.clear(), Items.clear(), Nodes.clear(), Level.clear(), Holes = Worn = 0;
        for (int I = 0; I < Small; ++I) Append(All[I].Id, All[I].Low, All[I].High);
        while (Items.size() % 8) Items.push_back(-1);
        Packed = (int)Items.size(), Large = Big;
        for (int I = Small; I < (int)All.size(); ++I) Append(All[I].Id, All[I].Low, All[I].High);
        for (int From = -1, Size = Packed / 8; Size > 1 || (From < 0 && Size);) { // Уровни снизу вверх
            int Start = (int)Nodes.size(); Level.push_back(Start);
            for (int I = 0; I < Size; ++I) {
                if (I % 8 == 0) Nodes.push_back(Empty());
                const Node& N = From < 0 ? Leaves[I] : Nodes[From + I];
                Write(Nodes[Start + I / 8], I % 8, {Least(N.Low[0]), Least(N.Low[1]), Least(N.Low[2])}, {Most(N.High[0]), Most(N.High[1]), Most(N.High[2])});
            }
            From = Start, Size = (Size + 7) / 8;
        }
    }
    template <class Fn> void Touch(Vec3 Low, Vec3 High, Fn&& Do) const { // Все, чьи габариты пересекают коробку
        const Wv A = Low, B = High; int Stack[64], Top = 0;
        auto Test = [&](const Node& N) { return Frozen::Bits((N.Low[0] <= B.X) & (N.High[0] >= A.X) & (N.Low[1] <= B.Y) & (N.High[1] >= A.Y) & (N.Low[2] <= B.Z) & (N.High[2] >= A.Z)); };
        auto Leaf = [&](int J) { for (int M = Test(Leaves[J]); M; M &= M - 1) Do(Items[J * 8 + std::countr_zero((unsigned)M)]); };
        for (int J = Packed / 8; J < (int)Leaves.size(); ++J) Leaf(J);
        if (!Level.empty()) Stack[Top++] = Code((int)Level.size() - 1, 0);
        while (Top) {
            int C = Stack[--Top], L = C >> 24, J = C & 0xFFFFFF;
            for (int M = Test(Nodes[Level[L] + J]); M; M &= M - 1) { int K = J * 8 + std::countr_zero((unsigned)M); if (L) Stack[Top++] = Code(L - 1, K); else Leaf(K); }
        }
    }
    template <class Fn> void Pierce(Vec3 From, Vec3 Dir, const float& Far, Fn&& Do) const { // Все, чьи габариты луч задевает ближе Far, от ближних к дальним. Do уменьшает Far, когда находит попадание
        auto Turn = [](float V) { return 1 / (std::fabs(V) < 1e-12f ? 1e-12f : V); };
        const Wv O = From, D = Vec3{Turn(Dir.X), Turn(Dir.Y), Turn(Dir.Z)}; struct Step { float Near; int Code; } Stack[128]; int Top = 0;
        auto Open = [&](const Node& N, auto&& Each) { // Попавшие дети: сначала дальние, чтобы ближний оказался на вершине стопки
            Wf X0 = (N.Low[0] - O.X) * D.X, X1 = (N.High[0] - O.X) * D.X, Y0 = (N.Low[1] - O.Y) * D.Y, Y1 = (N.High[1] - O.Y) * D.Y, Z0 = (N.Low[2] - O.Z) * D.Z, Z1 = (N.High[2] - O.Z) * D.Z;
            Wf In = Max(Max(Min(X0, X1), Min(Y0, Y1)), Max(Min(Z0, Z1), 0.f)), Out = Min(Min(Max(X0, X1), Max(Y0, Y1)), Max(Z0, Z1)); float Near[8]; In.Store(Near);
            for (int M = Frozen::Bits((In <= Out) & (In <= Wf(Far)) & (N.Low[0] <= N.High[0])); M;) { int Best = std::countr_zero((unsigned)M); for (int R = M & (M - 1); R; R &= R - 1) if (int K = std::countr_zero((unsigned)R); Near[K] > Near[Best]) Best = K; M &= ~(1 << Best), Each(Best, Near[Best]); }
        };
        auto Leaf = [&](int J) { Step Own[8]; int Count = 0; Open(Leaves[J], [&](int K, float Near) { Own[Count++] = {Near, Items[J * 8 + K]}; }); while (Count--) if (Own[Count].Near <= Far) Do(Own[Count].Code); };
        for (int J = Packed / 8; J < (int)Leaves.size(); ++J) Leaf(J);
        if (!Level.empty()) Stack[Top++] = {0, Code((int)Level.size() - 1, 0)};
        while (Top) {
            Step S = Stack[--Top]; int L = S.Code >> 24, J = S.Code & 0xFFFFFF;
            if (S.Near > Far) continue;
            if (L < 0) Leaf(J); else Open(Nodes[Level[L] + J], [&](int K, float Near) { Stack[Top++] = {Near, Code(L - 1, J * 8 + K)}; });
        }
    }
private:
    struct Node { Wf Low[3], High[3]; };
    std::vector<Node> Leaves, Nodes; std::vector<int> Items, Where, Level; // Items - номера тел в листьях (-1 - пусто), Where - место тела, Level - начала уровней в Nodes
    int Packed = 0, Large = 0, Holes = 0, Worn = 0; // Сколько мест занимает дерево, больших тел в хвосте, дыр и расширений
    void Append(int Id, Vec3 Low, Vec3 High) {
        int Place = (int)Items.size();
        if (Id >= (int)Where.size()) Where.resize(Id + 1, -1);
        if (Place % 8 == 0) Leaves.push_back(Empty());
        Items.push_back(Id), Where[Id] = Place, Write(Leaves[Place / 8], Place % 8, Low, High);
    }
    static int Code(int L, int J) { return int(uint32_t(L) << 24 | uint32_t(J)); } // Уровень -1 - лист
    static Node Empty() { Wf A = 1e30f, B = -1e30f; return {{A, A, A}, {B, B, B}}; }
    static float Extent(Vec3 A, Vec3 B) { return std::max({B.X - A.X, B.Y - A.Y, B.Z - A.Z}); }
    static void Write(Node& N, int K, Vec3 A, Vec3 B) { const float V[6] = {A.X, A.Y, A.Z, B.X, B.Y, B.Z}; for (int I = 0; I < 6; ++I) ((float*)&N)[I * 8 + K] = V[I]; }
    void Wipe(int Place) { Write(Leaves[Place / 8], Place % 8, {1e30f, 1e30f, 1e30f}, {-1e30f, -1e30f, -1e30f}); }
};

} // namespace Frozen
