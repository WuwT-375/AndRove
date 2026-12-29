#pragma once
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <utility>

namespace Frozen {

struct Vec3 {
    float X = 0, Y = 0, Z = 0;
    Vec3 operator+(Vec3 B) const { return {X + B.X, Y + B.Y, Z + B.Z}; }
    Vec3 operator-(Vec3 B) const { return {X - B.X, Y - B.Y, Z - B.Z}; }
    Vec3 operator*(Vec3 B) const { return {X * B.X, Y * B.Y, Z * B.Z}; }
    Vec3 operator*(float S) const { return {X * S, Y * S, Z * S}; }
    Vec3 operator/(float S) const { return *this * (1 / S); }
    Vec3 operator-() const { return {-X, -Y, -Z}; }
    Vec3& operator+=(Vec3 B) { return *this = *this + B; }
    Vec3& operator-=(Vec3 B) { return *this = *this - B; }
    Vec3& operator*=(float S) { return *this = *this * S; }
    bool operator==(const Vec3&) const = default;
};
inline float Dot(Vec3 A, Vec3 B) { return A.X * B.X + A.Y * B.Y + A.Z * B.Z; }
inline Vec3 Cross(Vec3 A, Vec3 B) { return {A.Y * B.Z - A.Z * B.Y, A.Z * B.X - A.X * B.Z, A.X * B.Y - A.Y * B.X}; }
inline float Length(Vec3 A) { return std::sqrt(Dot(A, A)); }
inline Vec3 Normalize(Vec3 A) { return A * (1 / std::max(Length(A), 1e-12f)); }
inline Vec3 Inverse(Vec3 A) { return {1 / A.X, 1 / A.Y, 1 / A.Z}; }
inline Vec3 Min(Vec3 A, Vec3 B) { return {std::min(A.X, B.X), std::min(A.Y, B.Y), std::min(A.Z, B.Z)}; }
inline Vec3 Max(Vec3 A, Vec3 B) { return {std::max(A.X, B.X), std::max(A.Y, B.Y), std::max(A.Z, B.Z)}; }
inline Vec3 Perpendicular(Vec3 N) { return Normalize(std::fabs(N.X) > .57f ? Vec3{N.Y, -N.X, 0} : Vec3{0, N.Z, -N.Y}); }

struct Mat3 { // Матрица 3x3, хранится по столбцам
    Vec3 A{1, 0, 0}, B{0, 1, 0}, C{0, 0, 1};
    Vec3 operator*(Vec3 V) const { return A * V.X + B * V.Y + C * V.Z; }
    Vec3 ToLocal(Vec3 V) const { return {Dot(A, V), Dot(B, V), Dot(C, V)}; }
    Mat3 Conjugate(Vec3 D) const { // M * Diag(D) * Mᵀ
        auto Column = [&](float X, float Y, float Z) { return A * (D.X * X) + B * (D.Y * Y) + C * (D.Z * Z); };
        return {Column(A.X, B.X, C.X), Column(A.Y, B.Y, C.Y), Column(A.Z, B.Z, C.Z)};
    }
};

struct Sym3 { // Симметричная матрица: Xx Xy Xz Yy Yz Zz
    float Xx = 0, Xy = 0, Xz = 0, Yy = 0, Yz = 0, Zz = 0;
    Vec3 operator*(Vec3 V) const { return {Xx * V.X + Xy * V.Y + Xz * V.Z, Xy * V.X + Yy * V.Y + Yz * V.Z, Xz * V.X + Yz * V.Y + Zz * V.Z}; }
    Sym3 operator+(const Sym3& B) const { return {Xx + B.Xx, Xy + B.Xy, Xz + B.Xz, Yy + B.Yy, Yz + B.Yz, Zz + B.Zz}; }
    Sym3 operator*(float S) const { return {Xx * S, Xy * S, Xz * S, Yy * S, Yz * S, Zz * S}; }
    static Sym3 Outer(Vec3 V) { return {V.X * V.X, V.X * V.Y, V.X * V.Z, V.Y * V.Y, V.Y * V.Z, V.Z * V.Z}; }
    Sym3 Scale(Vec3 V) const { return {Xx * V.X * V.X, Xy * V.X * V.Y, Xz * V.X * V.Z, Yy * V.Y * V.Y, Yz * V.Y * V.Z, Zz * V.Z * V.Z}; }
    Sym3 Turn(const Mat3& R) const { // R * S * Rᵀ
        Vec3 X = R * Vec3{Xx, Xy, Xz}, Y = R * Vec3{Xy, Yy, Yz}, Z = R * Vec3{Xz, Yz, Zz}; // Столбцы R * S
        auto At = [&](float Vec3::*I, float Vec3::*J) { return X.*I * R.A.*J + Y.*I * R.B.*J + Z.*I * R.C.*J; };
        return {At(&Vec3::X, &Vec3::X), At(&Vec3::X, &Vec3::Y), At(&Vec3::X, &Vec3::Z), At(&Vec3::Y, &Vec3::Y), At(&Vec3::Y, &Vec3::Z), At(&Vec3::Z, &Vec3::Z)};
    }
    Sym3 Spread() const { float T = Xx + Yy + Zz; return {T - Xx, -Xy, -Xz, T - Yy, -Yz, T - Zz}; } // Тензор инерции из средних квадратов координат
    Sym3 Inverse() const {
        float A = Yy * Zz - Yz * Yz, B = Xz * Yz - Xy * Zz, C = Xy * Yz - Xz * Yy, D = Xx * A + Xy * B + Xz * C, S = 1 / (std::fabs(D) > 1e-30f ? D : 1e-30f);
        return {A * S, B * S, C * S, (Xx * Zz - Xz * Xz) * S, (Xy * Xz - Xx * Yz) * S, (Xx * Yy - Xy * Xy) * S};
    }
};

struct Quat {
    float X = 0, Y = 0, Z = 0, W = 1;
    bool operator==(const Quat&) const = default;
    static Quat FromAxis(Vec3 Axis, float Angle) {
        Vec3 V = Normalize(Axis) * std::sin(Angle / 2);
        return {V.X, V.Y, V.Z, std::cos(Angle / 2)};
    }
    Quat Integrate(Vec3 R) const { // Малый поворот на вектор R
        R *= .5f;
        Quat Q{X + R.X * W + R.Y * Z - R.Z * Y, Y + R.Y * W + R.Z * X - R.X * Z, Z + R.Z * W + R.X * Y - R.Y * X, W - R.X * X - R.Y * Y - R.Z * Z};
        float S = 1 / std::sqrt(Q.X * Q.X + Q.Y * Q.Y + Q.Z * Q.Z + Q.W * Q.W);
        return {Q.X * S, Q.Y * S, Q.Z * S, Q.W * S};
    }
    Quat operator*(Quat B) const {
        return {W * B.X + X * B.W + Y * B.Z - Z * B.Y, W * B.Y - X * B.Z + Y * B.W + Z * B.X, W * B.Z + X * B.Y - Y * B.X + Z * B.W, W * B.W - X * B.X - Y * B.Y - Z * B.Z};
    }
    Quat Turn(Vec3 R) const { // Точный поворот на вектор R
        float A = Length(R);
        return A < 1e-3f ? Integrate(R) : FromAxis(R, A) * *this;
    }
    Mat3 ToMatrix() const {
        return {{1 - 2 * (Y * Y + Z * Z), 2 * (X * Y + W * Z), 2 * (X * Z - W * Y)},
                {2 * (X * Y - W * Z), 1 - 2 * (X * X + Z * Z), 2 * (Y * Z + W * X)},
                {2 * (X * Z + W * Y), 2 * (Y * Z - W * X), 1 - 2 * (X * X + Y * Y)}};
    }
    Quat Conjugate() const { return {-X, -Y, -Z, W}; }
    Vec3 operator*(Vec3 V) const { Vec3 Q{X, Y, Z}, T = Cross(Q, V) * 2; return V + T * W + Cross(Q, T); }
    static Quat FromMatrix(const Mat3& M) {
        float T = M.A.X + M.B.Y + M.C.Z; Quat Q;
        if (T > 0) { float S = std::sqrt(T + 1) * 2; Q = {(M.B.Z - M.C.Y) / S, (M.C.X - M.A.Z) / S, (M.A.Y - M.B.X) / S, S / 4}; }
        else if (M.A.X > M.B.Y && M.A.X > M.C.Z) { float S = std::sqrt(1 + M.A.X - M.B.Y - M.C.Z) * 2; Q = {S / 4, (M.B.X + M.A.Y) / S, (M.C.X + M.A.Z) / S, (M.B.Z - M.C.Y) / S}; }
        else if (M.B.Y > M.C.Z) { float S = std::sqrt(1 + M.B.Y - M.A.X - M.C.Z) * 2; Q = {(M.B.X + M.A.Y) / S, S / 4, (M.C.Y + M.B.Z) / S, (M.C.X - M.A.Z) / S}; }
        else { float S = std::sqrt(1 + M.C.Z - M.A.X - M.B.Y) * 2; Q = {(M.C.X + M.A.Z) / S, (M.C.Y + M.B.Z) / S, S / 4, (M.A.Y - M.B.X) / S}; }
        return Q.Unit();
    }
    Quat Unit() const { float S = X * X + Y * Y + Z * Z + W * W; if (!(S > 1e-20f && S < 1e20f)) return {}; S = 1 / std::sqrt(S); return {X * S, Y * S, Z * S, W * S}; }
    static Quat Blend(Quat A, Quat B, float T) { // Кратчайший плавный поворот от A к B
        float S = A.X * B.X + A.Y * B.Y + A.Z * B.Z + A.W * B.W < 0 ? -T : T, R = 1 - T;
        return Quat{A.X * R + B.X * S, A.Y * R + B.Y * S, A.Z * R + B.Z * S, A.W * R + B.W * S}.Unit();
    }
};

struct Frame { // Положение и поворот (CFrame)
    Vec3 Position; Quat Rotation;
    bool operator==(const Frame&) const = default;
    Frame operator*(const Frame& B) const { return {Position + Rotation * B.Position, (Rotation * B.Rotation).Unit()}; }
    Vec3 operator*(Vec3 P) const { return Position + Rotation * P; }
    Frame Inverse() const { Quat Q = Rotation.Conjugate(); return {-(Q * Position), Q}; }
    static Frame LookAt(Vec3 From, Vec3 To, Vec3 Up = {0, 1, 0}) { // Взгляд вдоль -Z
        Vec3 Z = From - To; if (Dot(Z, Z) < 1e-12f) return {From, {}};
        Z = Normalize(Z); Vec3 X = Cross(Up, Z); X = Dot(X, X) < 1e-8f ? Perpendicular(Z) : Normalize(X);
        return {From, Quat::FromMatrix({X, Cross(Z, X), Z})};
    }
};

} // namespace Frozen
