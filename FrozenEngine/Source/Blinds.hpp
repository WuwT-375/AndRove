#pragma once
#include "Simd.hpp"

namespace Frozen {

struct Mat4 { // Столбцами, как в OpenGL
    float M[16] = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1};
    Mat4 operator*(const Mat4& B) const { Mat4 R; for (int C = 0; C < 4; ++C) for (int I = 0; I < 4; ++I) { R.M[C * 4 + I] = 0; for (int K = 0; K < 4; ++K) R.M[C * 4 + I] += M[K * 4 + I] * B.M[C * 4 + K]; } return R; }
    static Mat4 View(const Frame& F) { Mat3 R = F.Rotation.ToMatrix(); Vec3 T = R.ToLocal(-F.Position); return {{R.A.X, R.B.X, R.C.X, 0, R.A.Y, R.B.Y, R.C.Y, 0, R.A.Z, R.B.Z, R.C.Z, 0, T.X, T.Y, T.Z, 1}}; }
    static Mat4 Perspective(float Focal, float Aspect, float Near, float Far) { return {{Focal / Aspect, 0, 0, 0, 0, Focal, 0, 0, 0, 0, (Far + Near) / (Near - Far), -1, 0, 0, 2 * Far * Near / (Near - Far), 0}}; }
    static Mat4 Ortho(float R, float Near, float Far) { return {{1 / R, 0, 0, 0, 0, 1 / R, 0, 0, 0, 0, 2 / (Near - Far), 0, 0, 0, (Far + Near) / (Near - Far), 1}}; }
    void Apply(Vec3 P, float* Out) const { for (int I = 0; I < 4; ++I) Out[I] = M[I] * P.X + M[4 + I] * P.Y + M[8 + I] * P.Z + M[12 + I]; }
};

struct Funnel { // Пирамида видимости: 6 плоскостей
    Vec3 N[6]; float D[6]; Funnel() = default;
    Funnel(const Mat4& V) { for (int I = 0; I < 6; ++I) { int A = I / 2; float S = I & 1 ? -1.f : 1.f; auto At = [&](int C) { return V.M[C * 4 + 3] + S * V.M[C * 4 + A]; }; Vec3 P{At(0), At(1), At(2)}; float L = 1 / std::max(Length(P), 1e-12f); N[I] = P * L, D[I] = At(3) * L; } }
    bool Sees(Vec3 Low, Vec3 High) const { for (int I = 0; I < 6; ++I) if (Dot(N[I], {N[I].X > 0 ? High.X : Low.X, N[I].Y > 0 ? High.Y : Low.Y, N[I].Z > 0 ? High.Z : Low.Z}) + D[I] < 0) return false; return true; }
    bool Sees(Vec3 C, float R) const { for (int I = 0; I < 6; ++I) if (Dot(N[I], C) + D[I] < -R) return false; return true; }
};

class Blinds { // Заслоны: большие коробки рисуются в крошечную карту глубины, и всё, что целиком за ними, не попадает в видеокарту
public:
    static constexpr int Wide = 128, High = 72; int Drawn = 0;
    void Start(const Mat4& ViewProjection) { V = ViewProjection, Drawn = 0; for (auto& R : Depth) for (float& D : R) D = 0; }
    void Add(const Vec3 (&Corner)[8]) { // Углы коробки: бит 0 - X, 1 - Y, 2 - Z
        float X[8], Y[8], Z[8]; for (int I = 0; I < 8; ++I) if (!Project(Corner[I], X[I], Y[I], Z[I])) return; // Подошла вплотную к камере - не годится
        float Lx = 1e9f, Hx = -1e9f, Ly = 1e9f, Hy = -1e9f; for (int I = 0; I < 8; ++I) Lx = std::min(Lx, X[I]), Hx = std::max(Hx, X[I]), Ly = std::min(Ly, Y[I]), Hy = std::max(Hy, Y[I]); if (Hx < 0 || Hy < 0 || Lx > Wide || Ly > High || (Hx - Lx) * (Hy - Ly) < 12) return;
        struct Face { float A, B, C; } Front[6]; int Faces = 0; static const uint8_t Side[6][4] = {{0, 4, 6, 2}, {1, 3, 7, 5}, {0, 1, 5, 4}, {2, 6, 7, 3}, {0, 2, 3, 1}, {4, 5, 7, 6}}; // 1 / глубина линейна по экрану: у каждой передней грани своя плоскость
        for (auto& S : Side) { int A = S[0], B = S[1], C = S[2]; float Ux = X[B] - X[A], Uy = Y[B] - Y[A], Wx = X[C] - X[A], Wy = Y[C] - Y[A], Det = Ux * Wy - Uy * Wx; if (Det <= 1e-3f) continue; float Du = Z[B] - Z[A], Dw = Z[C] - Z[A], Gx = (Du * Wy - Dw * Uy) / Det, Gy = (Dw * Ux - Du * Wx) / Det; Front[Faces++] = {Gx, Gy, Z[A] - Gx * X[A] - Gy * Y[A] - .5f * (std::fabs(Gx) + std::fabs(Gy))}; }
        if (!Faces) return;
        int Order[8], Hull[16], N = 0; for (int I = 0; I < 8; ++I) Order[I] = I; std::sort(Order, Order + 8, [&](int A, int B) { return X[A] != X[B] ? X[A] < X[B] : Y[A] < Y[B]; }); // Контур
        auto Turn = [&](int A, int B, int C) { return (X[B] - X[A]) * (Y[C] - Y[A]) - (Y[B] - Y[A]) * (X[C] - X[A]); };
        for (int I = 0; I < 8; ++I) { while (N > 1 && Turn(Hull[N - 2], Hull[N - 1], Order[I]) <= 0) --N; Hull[N++] = Order[I]; } for (int I = 6, T = N + 1; I >= 0; --I) { while (N >= T && Turn(Hull[N - 2], Hull[N - 1], Order[I]) <= 0) --N; Hull[N++] = Order[I]; } if (--N < 3) return;
        ++Drawn; for (int Row = std::max(0, (int)Ly); Row < std::min(High, (int)Hy + 1); ++Row) { // Закрашиваем только клетки, закрытые целиком
            float From = 0, To = Wide, Cy = Row + .5f; for (int I = 0; I < N; ++I) { int A = Hull[I], B = Hull[(I + 1) % N]; float Nx = Y[A] - Y[B], Ny = X[B] - X[A], C = -(Nx * X[A] + Ny * Y[A]), Need = .5f * (std::fabs(Nx) + std::fabs(Ny)) - Ny * Cy - C; if (std::fabs(Nx) < 1e-6f) { if (Need > 0) To = -1; } else if (Nx > 0) From = std::max(From, Need / Nx - .5f); else To = std::min(To, Need / Nx + .5f); }
            for (int I = (int)std::ceil(From), E = (int)std::floor(To); I < E; ++I) { float D = 1e9f; for (int F = 0; F < Faces; ++F) D = std::min(D, Front[F].A * (I + .5f) + Front[F].B * Cy + Front[F].C); Depth[Row][I] = std::max(Depth[Row][I], D); }
        }
    }
    void Add(Vec3 Low, Vec3 Top) { Vec3 C[8]; for (int I = 0; I < 8; ++I) C[I] = {I & 1 ? Top.X : Low.X, I & 2 ? Top.Y : Low.Y, I & 4 ? Top.Z : Low.Z}; Add(C); }
    bool Hides(Vec3 Low, Vec3 Top) const { // Коробка целиком за заслонами
        if (!Drawn) return false; float Lx = 1e9f, Hx = -1e9f, Ly = 1e9f, Hy = -1e9f, Near = 0;
        for (int I = 0; I < 8; ++I) { float X, Y, Z; if (!Project({I & 1 ? Top.X : Low.X, I & 2 ? Top.Y : Low.Y, I & 4 ? Top.Z : Low.Z}, X, Y, Z)) return false; Lx = std::min(Lx, X), Hx = std::max(Hx, X), Ly = std::min(Ly, Y), Hy = std::max(Hy, Y), Near = std::max(Near, Z); }
        int X0 = std::max(0, (int)std::floor(Lx)), X1 = std::min(Wide - 1, (int)std::floor(Hx)), Y0 = std::max(0, (int)std::floor(Ly)), Y1 = std::min(High - 1, (int)std::floor(Hy)); if (X0 > X1 || Y0 > Y1) return false;
        for (int Y = Y0; Y <= Y1; ++Y) for (int X = X0; X <= X1; ++X) if (Depth[Y][X] < Near) return false;
        return true;
    }
private:
    Mat4 V; float Depth[High][Wide];
    bool Project(Vec3 P, float& X, float& Y, float& Z) const { float C[4]; V.Apply(P, C); if (C[3] < .2f) return false; Z = 1 / C[3], X = (C[0] * Z * .5f + .5f) * Wide, Y = (C[1] * Z * .5f + .5f) * High; return true; }
};

} // namespace Frozen
