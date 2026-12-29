#pragma once
#include "Simd.hpp"
#include <memory>
#include <vector>

namespace Frozen {

enum class Shape : uint8_t { Box, Sphere, Pyramid, Tetrahedron, Plane, Cylinder, Cone, Wedge, Octahedron, Hull, Count }; // Hull - выпуклая оболочка модели

// Выпуклая оболочка: строится из набора точек, поэтому новая форма - это просто список вершин
struct Hull {
    struct Edge { uint8_t A, B, F, G; }; // Вершины A->B на грани F, соседняя грань G
    std::vector<Vec3> Points, Normals;
    std::vector<uint8_t> Index, Start{0}; // Грань F: Index[Start[F]..Start[F+1]), обход против часовой
    std::vector<Edge> Edges;
    Vec3 Center; Sym3 Second; // Центр масс и средние произведения координат вокруг него (для тензора инерции)
    float Volume = 0;

    Hull(std::vector<Vec3> P) : Points(std::move(P)) {
        int Count = (int)Points.size();
        for (int I = 0; I < Count; ++I) for (int J = I + 1; J < Count; ++J) for (int K = J + 1; K < Count; ++K) {
            Vec3 N = Cross(Points[J] - Points[I], Points[K] - Points[I]);
            if (Length(N) < 1e-5f) continue;
            N = Normalize(N);
            float D = Dot(N, Points[I]), Low = 0, High = 0;
            for (Vec3 Q : Points) Low = std::min(Low, Dot(N, Q) - D), High = std::max(High, Dot(N, Q) - D);
            if (Low < -1e-4f && High > 1e-4f) continue;
            if (High > 1e-4f) N = -N, D = -D;
            if (std::any_of(Normals.begin(), Normals.end(), [&](Vec3 M) { return Dot(M, N) > .9999f; })) continue;
            std::vector<uint8_t> Face;
            Vec3 Mid, U = Perpendicular(N), V = Cross(N, U);
            for (int Q = 0; Q < Count; ++Q) if (std::fabs(Dot(N, Points[Q]) - D) < 1e-4f) Face.push_back((uint8_t)Q), Mid += Points[Q];
            Mid *= 1.f / Face.size();
            auto Angle = [&](int Q) { return std::atan2(Dot(Points[Q] - Mid, V), Dot(Points[Q] - Mid, U)); };
            std::sort(Face.begin(), Face.end(), [&](int A, int B) { return Angle(A) < Angle(B); });
            Normals.push_back(N);
            Index.insert(Index.end(), Face.begin(), Face.end());
            Start.push_back((uint8_t)Index.size());
        }
        int Faces = (int)Normals.size();
        auto EachEdge = [&](auto Do) {
            for (int F = 0; F < Faces; ++F) for (int I = Start[F], E = Start[F + 1]; I < E; ++I) Do(F, Index[I], Index[I + 1 < E ? I + 1 : Start[F]]);
        };
        EachEdge([&](int F, int A, int B) {
            if (A < B) EachEdge([&](int G, int C, int D) { if (C == B && D == A) Edges.push_back({(uint8_t)A, (uint8_t)B, (uint8_t)F, (uint8_t)G}); });
        });
        auto EachTetrahedron = [&](auto Do) {
            for (int F = 0; F < Faces; ++F) for (int I = Start[F] + 1; I + 1 < Start[F + 1]; ++I) {
                Vec3 A = Points[Index[Start[F]]], B = Points[Index[I]], C = Points[Index[I + 1]];
                Do(A, B, C, Dot(A, Cross(B, C)) / 6);
            }
        };
        EachTetrahedron([&](Vec3 A, Vec3 B, Vec3 C, float V) { Volume += V; Center += (A + B + C) * (V / 4); });
        if (Volume < 1e-9f) { Volume = 1, Center = {}, Second = {1 / 12.f, 0, 0, 1 / 12.f, 0, 1 / 12.f}; return; }
        Center *= 1 / Volume;
        EachTetrahedron([&](Vec3 A, Vec3 B, Vec3 C, float V) {
            Vec3 O = -Center; A -= Center, B -= Center, C -= Center; Vec3 S = A + B + C + O; // Тетраэдры сходятся в начале координат, а моменты нужны вокруг центра масс
            Second = Second + (Sym3::Outer(A) + Sym3::Outer(B) + Sym3::Outer(C) + Sym3::Outer(O) + Sym3::Outer(S)) * (V / 20 / Volume);
        });
    }

    static std::shared_ptr<const Hull> Wrap(const std::vector<Vec3>& Cloud, int Limit = 32) { // Оболочка облака точек: крайние точки по направлениям, равномерно покрывающим сферу
        std::vector<Vec3> Out;
        for (int I = 0; I < Limit && !Cloud.empty(); ++I) {
            float Y = 1 - (I + .5f) * 2 / Limit, R = std::sqrt(std::max(0.f, 1 - Y * Y)), A = I * 2.3999632f; Vec3 D{std::cos(A) * R, Y, std::sin(A) * R}, Best = Cloud[0];
            for (Vec3 P : Cloud) if (Dot(P, D) > Dot(Best, D)) Best = P;
            if (std::none_of(Out.begin(), Out.end(), [&](Vec3 P) { return Length(P - Best) < .02f; })) Out.push_back(Best);
        }
        if (Out.size() >= 4) if (auto H = std::make_shared<const Hull>(Out); H->Volume > 1e-4f && H->Normals.size() >= 4 && H->Normals.size() <= 64 && H->Index.size() < 250) return H;
        return std::make_shared<const Hull>(Get(Shape::Box)); // Плоские и вырожденные модели сталкиваются как коробки
    }
    static const Hull& Get(Shape Kind) { // Единичные формы, размер задаётся масштабом объекта
        static const auto Table = [] {
            const float H = .5f;
            const int Sides = 16;
            std::vector<Vec3> Box, Cylinder, Cone{{0, H, 0}};
            for (int I = 0; I < 8; ++I) Box.push_back({I & 1 ? H : -H, I & 2 ? H : -H, I & 4 ? H : -H});
            for (int I = 0; I < Sides; ++I) {
                float A = 6.2831853f * I / Sides, X = std::cos(A) * H, Z = std::sin(A) * H;
                Cylinder.push_back({-H, X, Z}), Cylinder.push_back({H, X, Z}), Cone.push_back({X, -H, Z});
            }
            return std::vector<Hull>{
                Box, Box, // Для шара оболочка не используется: он считается аналитически
                std::vector<Vec3>{{-H, -H, -H}, {H, -H, -H}, {H, -H, H}, {-H, -H, H}, {0, H, 0}},
                std::vector<Vec3>{{H, H, H}, {H, -H, -H}, {-H, H, -H}, {-H, -H, H}},
                Box, Cylinder, Cone,
                std::vector<Vec3>{{-H, -H, -H}, {H, -H, -H}, {-H, -H, H}, {H, -H, H}, {-H, H, H}, {H, H, H}}, // Клин как в Roblox: спереди (-Z) низко, сзади высоко. Цилиндр там тоже лежит вдоль X
                std::vector<Vec3>{{H, 0, 0}, {-H, 0, 0}, {0, H, 0}, {0, -H, 0}, {0, 0, H}, {0, 0, -H}}, Box};
        }();
        return Table[(int)Kind];
    }
};

struct Geometry { // Оболочка в размере объекта, разложенная для SIMD. Одинаковые объекты делят одну геометрию
    Shape Kind; Vec3 Size; std::shared_ptr<const Hull> Own; // Own - оболочка модели
    const Hull& Base;
    int Points, Faces, Edges, Wp, Wf4, We; // Wp, Wf4, We - шаг массивов, кратный 8
    float Radius = 0, Inner = 1e30f; // Радиусы описанной и вписанной сфер вокруг центра коробки
    std::vector<float> P, N, E; // P: X Y Z вершин. N: X Y Z D граней. E: по 15 чисел на ребро (-Nf, -Ng, Ng x Nf, начало, вектор)

    Geometry(Shape K, Vec3 S, std::shared_ptr<const Hull> H = nullptr) : Kind(K), Size(S), Own(std::move(H)), Base(Own ? *Own : Hull::Get(K)) {
        auto Pad = [](size_t N) { return int(N + 7) & ~7; };
        Points = (int)Base.Points.size(), Faces = (int)Base.Normals.size(), Edges = (int)Base.Edges.size();
        Wp = Pad(Points), Wf4 = Pad(Faces), We = Pad(Edges);
        if (K == Shape::Sphere) { Radius = S.X / 2; return; }
        P.resize(Wp * 3), N.resize(Wf4 * 4), E.resize(We * 15);
        auto Put = [](std::vector<float>& Out, int Step, int Row, int I, Vec3 V) { Out[Row * Step + I] = V.X, Out[(Row + 1) * Step + I] = V.Y, Out[(Row + 2) * Step + I] = V.Z; };
        for (int I = 0; I < Wp; ++I) { Vec3 V = Base.Points[std::min(I, Points - 1)] * S; Put(P, Wp, 0, I, V), Radius = std::max(Radius, Length(V)); } // Хвост заполнен копиями последней вершины
        for (int I = 0; I < Wf4; ++I) {
            int F = std::min(I, Faces - 1);
            Vec3 V = Normalize(Base.Normals[F] * Inverse(S));
            Put(N, Wf4, 0, I, V), N[3 * Wf4 + I] = Dot(V, Point(Base.Index[Base.Start[F]])), Inner = std::min(Inner, N[3 * Wf4 + I]);
        }
        if (Inner < 0) Inner = -Radius; // Центр коробки вне оболочки: отсеивать рёбра по вписанной сфере нельзя
        for (int I = 0; I < We; ++I) {
            Hull::Edge G = Base.Edges[std::min(I, Edges - 1)];
            Vec3 C = -Normal(G.F), D = -Normal(G.G);
            Put(E, We, 0, I, C), Put(E, We, 3, I, D), Put(E, We, 6, I, Cross(D, C)), Put(E, We, 9, I, Point(G.A)), Put(E, We, 12, I, Point(G.B) - Point(G.A));
        }
    }
    size_t Bytes() const { return sizeof(*this) + (P.capacity() + N.capacity() + E.capacity()) * 4; }
    Vec3 Point(int I) const { return {P[I], P[Wp + I], P[2 * Wp + I]}; }
    Vec3 Normal(int I) const { return {N[I], N[Wf4 + I], N[2 * Wf4 + I]}; }
    float Offset(int I) const { return N[3 * Wf4 + I]; }
};

} // namespace Frozen
