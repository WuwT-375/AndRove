#pragma once
#include "Maths.hpp"
#include <cstring>
#include <memory>
#include <string>
#include <string_view>
#include <variant>
#include <vector>

namespace Frozen {

class Instance; struct Table;
template <class T> class Ref { // Ссылка, которая держит объект живым. Счётчик лежит в самом объекте, всё живёт в одном потоке
public:
    Ref() = default; Ref(T* P) : P(P) { if (P) P->Hold(); } Ref(const Ref& B) : Ref(B.P) {} Ref(Ref&& B) noexcept : P(B.P) { B.P = nullptr; } ~Ref() { if (P) P->Release(); }
    Ref& operator=(Ref B) noexcept { std::swap(P, B.P); return *this; }
    T* operator->() const { return P; } T& operator*() const { return *P; } T* Get() const { return P; } explicit operator bool() const { return P; } bool operator==(const Ref& B) const { return P == B.P; } bool operator==(const T* B) const { return P == B; }
private:
    T* P = nullptr;
};

class Weak { // Ссылка, которая не держит объект и сама обнуляется, когда он исчез. Нужна там, где объекты указывают друг на друга
public:
    Weak() = default; Weak(Instance* I) { Bind(I); } Weak(const Weak& B) { Bind(B.P); } ~Weak() { Free(); }
    Weak& operator=(Instance* I) { if (I != P) Free(), Bind(I); return *this; } Weak& operator=(const Weak& B) { return *this = B.P; } Weak& operator=(const Ref<Instance>& B) { return *this = B.Get(); }
    Instance* Get() const { return P; } Instance* operator->() const { return P; } Instance& operator*() const { return *P; } explicit operator bool() const { return P; } bool operator==(const Instance* B) const { return P == B; } operator Ref<Instance>() const { return Ref<Instance>(P); }
private:
    friend class Instance; Instance* P = nullptr; Weak *Prev = nullptr, *Next = nullptr; void Bind(Instance* I); void Free();
};

struct Vec2 { float X = 0, Y = 0; bool operator==(const Vec2&) const = default; Vec2 operator+(Vec2 B) const { return {X + B.X, Y + B.Y}; } Vec2 operator-(Vec2 B) const { return {X - B.X, Y - B.Y}; } Vec2 operator*(float S) const { return {X * S, Y * S}; } };
struct Color { float R = 1, G = 1, B = 1; bool operator==(const Color&) const = default; static Color Rgb(int R, int G, int B) { return {R / 255.f, G / 255.f, B / 255.f}; } Color(float R = 1, float G = 1, float B = 1) : R(R), G(G), B(B) {} Color(Vec3 V) : R(V.X), G(V.Y), B(V.Z) {} operator Vec3() const { return {R, G, B}; } };
struct Dim { float Scale = 0, Offset = 0; bool operator==(const Dim&) const = default; float Of(float Whole) const { return Scale * Whole + Offset; } }; // Доля от родителя + точки
struct Dim2 { Dim X, Y; bool operator==(const Dim2&) const = default; };
struct Choice { uint16_t Type = 0; int Index = 0; bool operator==(const Choice&) const = default; }; // Пункт перечисления, например Material.Grass
using Value = std::variant<std::monostate, bool, double, std::string, Vec3, Color, Vec2, Frame, Dim, Dim2, Choice, Ref<Instance>, std::shared_ptr<Table>>;
enum class Kind : uint8_t { Nil, Flag, Number, Text, Vector, Tint, Point, Place, Dim, Dim2, Choice, Object, Table }; // Порядок как в Value: Kind(V.index())
struct Table { std::vector<Value> List; std::vector<std::pair<std::string, Value>> Fields; }; // Для событий и атрибутов
using Values = std::vector<Value>;
inline const char* KindName(size_t K) { static const char* N[] = {"nil", "boolean", "number", "string", "Vector3", "Color3", "Vector2", "CFrame", "UDim", "UDim2", "EnumItem", "Instance", "table"}; return K < 13 ? N[K] : "?"; }

struct EnumInfo { const char* Name; std::vector<const char*> Items; int Find(std::string_view S) const { for (size_t I = 0; I < Items.size(); ++I) if (Items[I] == S) return (int)I; return -1; } };
const std::vector<EnumInfo>& Enums(); // Все перечисления. Номер в списке - Choice::Type

// ---------- Байты: сеть и сохранения ----------
struct Writer {
    std::vector<uint8_t> Data;
    void Byte(int V) { Data.push_back((uint8_t)V); }
    void Bytes(const void* P, size_t N) { Data.insert(Data.end(), (const uint8_t*)P, (const uint8_t*)P + N); }
    template <class T> void Raw(const T& V) { static_assert(std::is_trivially_copyable_v<T>); Bytes(&V, sizeof(T)); }
    void Var(uint64_t V) { for (; V > 127; V >>= 7) Byte(int(V & 127) | 128); Byte((int)V); } // Маленькие числа - один байт
    void Text(std::string_view S) { Var(S.size()), Bytes(S.data(), S.size()); }
};
struct Reader { // Читает чужие данные: при любой ошибке ставит Bad и дальше отдаёт нули
    const uint8_t *P, *End; bool Bad = false;
    Reader(const uint8_t* D, size_t N) : P(D), End(D + N) {}
    size_t Left() const { return Bad ? 0 : size_t(End - P); }
    int Byte() { if (P >= End) { Bad = true; return 0; } return *P++; }
    bool Bytes(void* Out, size_t N) { if (Left() < N) { Bad = true, std::memset(Out, 0, N); return false; } std::memcpy(Out, P, N), P += N; return true; }
    template <class T> T Raw() { T V{}; Bytes(&V, sizeof(T)); return V; }
    float Real() { float V = Raw<float>(); if (!std::isfinite(V)) Bad = true, V = 0; return V; }
    uint64_t Var() { uint64_t V = 0; for (int S = 0; S < 64; S += 7) { int B = Byte(); V |= uint64_t(B & 127) << S; if (B < 128) return V; } Bad = true; return 0; }
    std::string Text(size_t Limit = 1 << 20) { size_t N = Var(); if (N > Limit || N > Left()) { Bad = true; return {}; } std::string S((const char*)P, N); P += N; return S; }
};
inline void PackTurn(Writer& W, Quat Q) { // Поворот в 4 байта: три меньшие составляющие по 10 бит
    float V[4] = {Q.X, Q.Y, Q.Z, Q.W}; int Big = 0; for (int I = 1; I < 4; ++I) if (std::fabs(V[I]) > std::fabs(V[Big])) Big = I;
    uint32_t B = uint32_t(Big) << 30; for (int I = 0, S = 0; I < 4; ++I) if (I != Big) B |= uint32_t(std::clamp(int((V[I] * (V[Big] < 0 ? -1 : 1) * 1.41421356f * .5f + .5f) * 1023 + .5f), 0, 1023)) << S, S += 10; W.Raw(B);
}
inline Quat UnpackTurn(Reader& R) { uint32_t B = R.Raw<uint32_t>(); int Big = int(B >> 30); float V[4] = {}, Sum = 0; for (int I = 0, S = 0; I < 4; ++I) if (I != Big) V[I] = ((B >> S & 1023) / 1023.f * 2 - 1) * .70710678f, Sum += V[I] * V[I], S += 10; V[Big] = std::sqrt(std::max(0.f, 1 - Sum)); return Quat{V[0], V[1], V[2], V[3]}.Unit(); }
template <class Fn> void Write(Writer& W, const Value& V, Fn&& IdOf, int Depth = 0) { // IdOf(объект) - его сетевой номер
    W.Byte((int)V.index()); std::visit([&](auto& X) {
        using T = std::decay_t<decltype(X)>;
        if constexpr (std::is_same_v<T, bool>) W.Byte(X); else if constexpr (std::is_same_v<T, double>) W.Raw(X); else if constexpr (std::is_same_v<T, std::string>) W.Text(X); else if constexpr (std::is_same_v<T, Ref<Instance>>) W.Var(IdOf(X.Get()));
        else if constexpr (std::is_same_v<T, std::shared_ptr<Table>>) { size_t N = X && Depth < 8 ? X->List.size() : 0, M = X && Depth < 8 ? X->Fields.size() : 0; W.Var(N); for (size_t I = 0; I < N; ++I) Write(W, X->List[I], IdOf, Depth + 1); W.Var(M); for (size_t I = 0; I < M; ++I) W.Text(X->Fields[I].first), Write(W, X->Fields[I].second, IdOf, Depth + 1); }
        else if constexpr (!std::is_same_v<T, std::monostate>) W.Raw(X);
    }, V);
}
template <class Fn> Value Read(Reader& R, Fn&& ById, int Depth = 0) {
    switch (Kind(R.Byte())) {
        case Kind::Nil: return {}; case Kind::Flag: return R.Byte() != 0; case Kind::Number: return R.Raw<double>(); case Kind::Text: return R.Text();
        case Kind::Vector: { float X = R.Real(), Y = R.Real(), Z = R.Real(); return Vec3{X, Y, Z}; } case Kind::Tint: { float X = R.Real(), Y = R.Real(), Z = R.Real(); return Color(X, Y, Z); } case Kind::Point: { float X = R.Real(), Y = R.Real(); return Vec2{X, Y}; }
        case Kind::Place: { Frame F; F.Position.X = R.Real(), F.Position.Y = R.Real(), F.Position.Z = R.Real(), F.Rotation.X = R.Real(), F.Rotation.Y = R.Real(), F.Rotation.Z = R.Real(), F.Rotation.W = R.Real(), F.Rotation = F.Rotation.Unit(); return F; }
        case Kind::Dim: { float A = R.Real(), B = R.Real(); return Dim{A, B}; } case Kind::Dim2: { float A = R.Real(), B = R.Real(), C = R.Real(), D = R.Real(); return Dim2{{A, B}, {C, D}}; }
        case Kind::Choice: { Choice C = R.Raw<Choice>(); if (C.Type >= Enums().size() || C.Index < 0 || C.Index >= (int)Enums()[C.Type].Items.size()) R.Bad = true, C = {}; return C; }
        case Kind::Object: return Ref<Instance>(ById(R.Var()));
        case Kind::Table: { auto T = std::make_shared<Table>(); if (Depth > 8) { R.Bad = true; return {}; } size_t N = R.Var(); if (N > R.Left()) { R.Bad = true; return {}; } for (size_t I = 0; I < N && !R.Bad; ++I) T->List.push_back(Read(R, ById, Depth + 1)); size_t M = R.Var(); if (M > R.Left()) { R.Bad = true; return {}; } for (size_t I = 0; I < M && !R.Bad; ++I) { std::string K = R.Text(); T->Fields.push_back({std::move(K), Read(R, ById, Depth + 1)}); } return T; }
    }
    R.Bad = true; return {};
}

} // namespace Frozen
