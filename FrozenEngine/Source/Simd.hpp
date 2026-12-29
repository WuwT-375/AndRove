#pragma once
#include "Maths.hpp"
#if defined(__AVX2__)
#include <immintrin.h>
#elif defined(__SSE2__)
#include <emmintrin.h>
#elif defined(__aarch64__) && defined(__GNUC__)
#include <arm_neon.h>
#endif

namespace Frozen {
// 8 чисел за одну операцию. Три варианта одного кода: AVX2, пары по 4 числа (SSE2, NEON, WASM в GCC и Clang) и обычные циклы
constexpr int Lanes = 8;
#if defined(__AVX2__) && !defined(PlainSimd)
#define WideSimd
using RawF = __m256; using RawI = __m256i;
#define PickF(Avx, Pair, Each) Avx
#define PickI(Avx, Pair, Each) Avx
#elif (defined(__GNUC__) || defined(__clang__)) && !defined(PlainSimd)
#define PairSimd
typedef float F4 __attribute__((vector_size(16), may_alias)); typedef int32_t I4 __attribute__((vector_size(16), may_alias)); typedef uint32_t U4 __attribute__((vector_size(16), may_alias));
struct RawF { F4 L, H; }; struct RawI { I4 L, H; };
#define PickF(Avx, Pair, Each) Pair
#define PickI(Avx, Pair, Each) Pair
#else
struct RawF { float E[8]; }; struct RawI { int32_t E[8]; };
#define PickF(Avx, Pair, Each) [&] { RawF R; for (int I = 0; I < 8; ++I) R.E[I] = (Each); return R; }()
#define PickI(Avx, Pair, Each) [&] { RawI R; for (int I = 0; I < 8; ++I) R.E[I] = (Each); return R; }()
#endif
#define One(Out, Expr) [](auto V) { auto Op = [](auto X) { return Expr; }; return Out{Op(V.L), Op(V.H)}; }(A.V)
#define Two(Out, Expr) [](auto V, auto W) { auto Op = [](auto X, auto Y) { return Expr; }; return Out{Op(V.L, W.L), Op(V.H, W.H)}; }(A.V, B.V)
#define Mix(Out, Expr) [](auto U, auto V, auto W) { auto Op = [](auto M, auto X, auto Y) { return Expr; }; return Out{Op(U.L, V.L, W.L), Op(U.H, V.H, W.H)}; }(M.V, A.V, B.V)
#if defined(__GNUC__) // Single - не встраивать: у каждого тела цикла один вариант машинного кода, поэтому округления не зависят от числа потоков
#define Inline inline __attribute__((always_inline))
#define Single __attribute__((noinline))
#elif defined(_MSC_VER)
#define Inline __forceinline
#define Single __declspec(noinline)
#else
#define Inline inline
#define Single
#endif

struct Wi { // 8 целых или маска (0 / -1)
    RawI V;
    Wi() = default;
    Inline Wi(RawI A) : V(A) {}
    Inline Wi(int A) : V(PickI(_mm256_set1_epi32(A), (RawI{I4{A, A, A, A}, I4{A, A, A, A}}), A)) {}
    static Inline Wi Iota() { return PickI(_mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7), (RawI{I4{0, 1, 2, 3}, I4{4, 5, 6, 7}}), I); }
    static Inline Wi Load(const void* P) { Wi R; std::copy_n((const char*)P, 32, (char*)&R); return R; }
    Inline void Store(void* P) const { std::copy_n((const char*)&V, 32, (char*)P); }
};
struct Wf { // 8 дробных
    RawF V;
    Wf() = default;
    Inline Wf(RawF A) : V(A) {}
    Inline Wf(float A) : V(PickF(_mm256_set1_ps(A), (RawF{F4{A, A, A, A}, F4{A, A, A, A}}), A)) {}
    static Inline Wf Load(const float* P) { Wf R; std::copy_n((const char*)P, 32, (char*)&R); return R; }
    Inline void Store(float* P) const { std::copy_n((const char*)&V, 32, (char*)P); }
    Inline float operator[](int I) const { return ((const float*)&V)[I]; }
};
Inline Wf operator+(Wf A, Wf B) { return PickF(_mm256_add_ps(A.V, B.V), Two(RawF, X + Y), A.V.E[I] + B.V.E[I]); }
Inline Wf operator-(Wf A, Wf B) { return PickF(_mm256_sub_ps(A.V, B.V), Two(RawF, X - Y), A.V.E[I] - B.V.E[I]); }
Inline Wf operator*(Wf A, Wf B) { return PickF(_mm256_mul_ps(A.V, B.V), Two(RawF, X * Y), A.V.E[I] * B.V.E[I]); }
Inline Wf operator/(Wf A, Wf B) { return PickF(_mm256_div_ps(A.V, B.V), Two(RawF, X / Y), A.V.E[I] / B.V.E[I]); }
Inline Wf operator-(Wf A) { return Wf(0.f) - A; }
Inline Wi operator>(Wf A, Wf B) { return PickI(_mm256_castps_si256(_mm256_cmp_ps(A.V, B.V, _CMP_GT_OQ)), Two(RawI, (I4)(X > Y)), A.V.E[I] > B.V.E[I] ? -1 : 0); }
Inline Wi operator>=(Wf A, Wf B) { return PickI(_mm256_castps_si256(_mm256_cmp_ps(A.V, B.V, _CMP_GE_OQ)), Two(RawI, (I4)(X >= Y)), A.V.E[I] >= B.V.E[I] ? -1 : 0); }
Inline Wi operator<(Wf A, Wf B) { return B > A; }
Inline Wi operator<=(Wf A, Wf B) { return B >= A; }
Inline Wi operator+(Wi A, Wi B) { return PickI(_mm256_add_epi32(A.V, B.V), Two(RawI, I4(U4(X) + U4(Y))), A.V.E[I] + B.V.E[I]); }
Inline Wi operator-(Wi A, Wi B) { return PickI(_mm256_sub_epi32(A.V, B.V), Two(RawI, I4(U4(X) - U4(Y))), A.V.E[I] - B.V.E[I]); }
Inline Wi operator*(Wi A, Wi B) { return PickI(_mm256_mullo_epi32(A.V, B.V), Two(RawI, I4(U4(X) * U4(Y))), int32_t(uint32_t(A.V.E[I]) * uint32_t(B.V.E[I]))); }
Inline Wi operator&(Wi A, Wi B) { return PickI(_mm256_and_si256(A.V, B.V), Two(RawI, X & Y), A.V.E[I] & B.V.E[I]); }
Inline Wi operator|(Wi A, Wi B) { return PickI(_mm256_or_si256(A.V, B.V), Two(RawI, X | Y), A.V.E[I] | B.V.E[I]); }
Inline Wi operator>(Wi A, Wi B) { return PickI(_mm256_cmpgt_epi32(A.V, B.V), Two(RawI, (I4)(X > Y)), A.V.E[I] > B.V.E[I] ? -1 : 0); }
Inline Wi operator==(Wi A, Wi B) { return PickI(_mm256_cmpeq_epi32(A.V, B.V), Two(RawI, (I4)(X == Y)), A.V.E[I] == B.V.E[I] ? -1 : 0); }
template <int N> Inline Wi Left(Wi A) { return PickI(_mm256_slli_epi32(A.V, N), One(RawI, I4(U4(X) << N)), int32_t(uint32_t(A.V.E[I]) << N)); }
template <int N> Inline Wi Right(Wi A) { return PickI(_mm256_srli_epi32(A.V, N), One(RawI, I4(U4(X) >> N)), int32_t(uint32_t(A.V.E[I]) >> N)); } // Беззнаковый сдвиг
Inline Wf Select(Wi M, Wf A, Wf B) { return PickF(_mm256_blendv_ps(B.V, A.V, _mm256_castsi256_ps(M.V)), Mix(RawF, (F4)((M & (I4)X) | (~M & (I4)Y))), M.V.E[I] ? A.V.E[I] : B.V.E[I]); }
Inline Wi Select(Wi M, Wi A, Wi B) { return PickI(_mm256_blendv_epi8(B.V, A.V, M.V), Mix(RawI, (M & X) | (~M & Y)), M.V.E[I] ? A.V.E[I] : B.V.E[I]); }
Inline Wf Select(Wi M, float A, float B) { return Select(M, Wf(A), Wf(B)); }
Inline Wi ToInt(Wf A) { return PickI(_mm256_cvttps_epi32(A.V), One(RawI, __builtin_convertvector(X, I4)), (int32_t)A.V.E[I]); }
Inline Wf ToFloat(Wi A) { return PickF(_mm256_cvtepi32_ps(A.V), One(RawF, __builtin_convertvector(X, F4)), (float)A.V.E[I]); }
#if defined(PairSimd) && defined(__SSE2__)
#define Low4(X, Y) F4(_mm_min_ps(X, Y))
#define High4(X, Y) F4(_mm_max_ps(X, Y))
#define Root4(X) F4(_mm_sqrt_ps(X))
#elif defined(PairSimd) && defined(__aarch64__)
#define Low4(X, Y) F4(vminq_f32((float32x4_t)X, (float32x4_t)Y))
#define High4(X, Y) F4(vmaxq_f32((float32x4_t)X, (float32x4_t)Y))
#define Root4(X) F4(vsqrtq_f32((float32x4_t)X))
#else
#define Low4(X, Y) F4(X < Y ? X : Y)
#define High4(X, Y) F4(X > Y ? X : Y)
#define Root4(X) F4{std::sqrt(X[0]), std::sqrt(X[1]), std::sqrt(X[2]), std::sqrt(X[3])}
#endif
Inline Wf Min(Wf A, Wf B) { return PickF(_mm256_min_ps(A.V, B.V), Two(RawF, Low4(X, Y)), std::min(A.V.E[I], B.V.E[I])); }
Inline Wf Max(Wf A, Wf B) { return PickF(_mm256_max_ps(A.V, B.V), Two(RawF, High4(X, Y)), std::max(A.V.E[I], B.V.E[I])); }
Inline Wf Sqrt(Wf A) { return PickF(_mm256_sqrt_ps(A.V), One(RawF, Root4(X)), std::sqrt(A.V.E[I])); }
#if defined(WideSimd)
Inline Wf QuickSqrt(Wf A) { A = Max(A, 1e-20f); return _mm256_mul_ps(A.V, _mm256_rsqrt_ps(A.V)); }                          // Быстрый корень, точность ~0.04%
Inline Wf QuickInv(Wf A) { Wf R = _mm256_rsqrt_ps(A.V); return R * (Wf(1.5f) - Wf(.5f) * A * R * R); }                      // 1 / корень с уточнением Ньютона
Inline int Bits(Wi M) { return _mm256_movemask_ps(_mm256_castsi256_ps(M.V)); }                                              // Маска в виде 8 бит
#else
Inline Wf QuickSqrt(Wf A) { return Sqrt(A); }
Inline Wf QuickInv(Wf A) { return Wf(1.f) / Sqrt(A); }
Inline int Bits(Wi M) {
#if defined(PairSimd) && defined(__SSE2__)
    return _mm_movemask_ps((__m128)M.V.L) | _mm_movemask_ps((__m128)M.V.H) << 4;
#elif defined(PairSimd) && defined(__aarch64__)
    const I4 Place{1, 2, 4, 8}; return vaddvq_s32((int32x4_t)(M.V.L & Place)) | vaddvq_s32((int32x4_t)(M.V.H & Place)) << 4;
#else
    int E[8], R = 0; M.Store(E); for (int I = 0; I < 8; ++I) R |= (E[I] & 1) << I;
    return R;
#endif
}
#endif
Inline void Pairs(const float* P, Wi At, Wf& A, Wf& B) { // P[At] и P[At + 1]. Соседей читаем одной загрузкой: команда gather медленнее, а на многих процессорах ещё и замедлена защитой от Downfall
    alignas(32) int32_t I[8]; At.Store(I);
#if defined(WideSimd)
    auto Join = [&](int K) { return _mm_loadh_pi(_mm_loadl_pi(_mm_setzero_ps(), (const __m64*)(P + I[K])), (const __m64*)(P + I[K + 1])); };
    __m256 X = _mm256_insertf128_ps(_mm256_castps128_ps256(Join(0)), Join(4), 1), Y = _mm256_insertf128_ps(_mm256_castps128_ps256(Join(2)), Join(6), 1);
    A = _mm256_shuffle_ps(X, Y, 0x88), B = _mm256_shuffle_ps(X, Y, 0xDD);
#else
    float X[8], Y[8]; for (int K = 0; K < 8; ++K) X[K] = P[I[K]], Y[K] = P[I[K] + 1];
    A = Wf::Load(X), B = Wf::Load(Y);
#endif
}
#if defined(WideSimd)
Inline Wi Min(Wi A, Wi B) { return _mm256_min_epi32(A.V, B.V); }
Inline Wi Max(Wi A, Wi B) { return _mm256_max_epi32(A.V, B.V); }
#else
Inline Wi Min(Wi A, Wi B) { return Select(A > B, B, A); }
Inline Wi Max(Wi A, Wi B) { return Select(A > B, A, B); }
#endif
Inline Wi Weigh(Wi Color, Wi Share) { // Два 8-битных канала (маска 00FF00FF) умножить на долю от 0 до 256
#if defined(WideSimd)
    return _mm256_mullo_epi16(Color.V, _mm256_or_si256(Share.V, _mm256_slli_epi32(Share.V, 16)));
#else
    return Color * Share;
#endif
}
Inline Wi Pick(const void* P, const int* At) { // P[At[0]], P[At[1]]... Номера от 0 до 7
#if defined(WideSimd)
    return _mm256_permutevar8x32_epi32(Wi::Load(P).V, Wi::Load(At).V);
#else
    int32_t E[8]; for (int I = 0; I < 8; ++I) E[I] = ((const int32_t*)P)[At[I]];
    return Wi::Load(E);
#endif
}
Inline bool Any(Wi M) { return Bits(M) != 0; }
Inline float Least(Wf A) { float R[8]; A.Store(R); return std::min({R[0], R[1], R[2], R[3], R[4], R[5], R[6], R[7]}); }
Inline float Most(Wf A) { float R[8]; A.Store(R); return std::max({R[0], R[1], R[2], R[3], R[4], R[5], R[6], R[7]}); }
Inline void Transpose(Wf* R) { // 8 строк по 8 чисел <-> 8 столбцов
#if defined(WideSimd)
    __m256 A[8], B[8];
    for (int I = 0; I < 4; ++I) A[2 * I] = _mm256_unpacklo_ps(R[2 * I].V, R[2 * I + 1].V), A[2 * I + 1] = _mm256_unpackhi_ps(R[2 * I].V, R[2 * I + 1].V);
    for (int I = 0; I < 8; I += 4) for (int J = 0; J < 2; ++J) B[I + 2 * J] = _mm256_shuffle_ps(A[I + J], A[I + J + 2], 0x44), B[I + 2 * J + 1] = _mm256_shuffle_ps(A[I + J], A[I + J + 2], 0xEE);
    for (int I = 0; I < 4; ++I) R[I] = _mm256_permute2f128_ps(B[I], B[I + 4], 0x20), R[I + 4] = _mm256_permute2f128_ps(B[I], B[I + 4], 0x31);
#elif defined(PairSimd)
    auto Turn = [](F4 A, F4 B, F4 C, F4 D, F4* Out) {
#if defined(__SSE2__)
        __m128 E = A, F = B, G = C, H = D; _MM_TRANSPOSE4_PS(E, F, G, H); Out[0] = E, Out[1] = F, Out[2] = G, Out[3] = H;
#else
        Out[0] = F4{A[0], B[0], C[0], D[0]}, Out[1] = F4{A[1], B[1], C[1], D[1]}, Out[2] = F4{A[2], B[2], C[2], D[2]}, Out[3] = F4{A[3], B[3], C[3], D[3]};
#endif
    };
    F4 A[4], B[4], C[4], D[4];
    Turn(R[0].V.L, R[1].V.L, R[2].V.L, R[3].V.L, A), Turn(R[4].V.L, R[5].V.L, R[6].V.L, R[7].V.L, B), Turn(R[0].V.H, R[1].V.H, R[2].V.H, R[3].V.H, C), Turn(R[4].V.H, R[5].V.H, R[6].V.H, R[7].V.H, D);
    for (int I = 0; I < 4; ++I) R[I].V = {A[I], B[I]}, R[I + 4].V = {C[I], D[I]};
#else
    float M[8][8], T[8][8];
    for (int I = 0; I < 8; ++I) R[I].Store(M[I]);
    for (int I = 0; I < 8; ++I) for (int J = 0; J < 8; ++J) T[I][J] = M[J][I];
    for (int I = 0; I < 8; ++I) R[I] = Wf::Load(T[I]);
#endif
}

struct Wv { // 8 векторов сразу
    Wf X, Y, Z;
    Wv() = default;
    Inline Wv(Wf A, Wf B, Wf C) : X(A), Y(B), Z(C) {}
    Inline Wv(Vec3 A) : X(A.X), Y(A.Y), Z(A.Z) {}
    static Inline Wv Load(const float* P, int Stride) { return {Wf::Load(P), Wf::Load(P + Stride), Wf::Load(P + 2 * Stride)}; }
    Inline void Store(float* P, int Stride) const { X.Store(P), Y.Store(P + Stride), Z.Store(P + 2 * Stride); }
    Inline Vec3 operator[](int I) const { return {X[I], Y[I], Z[I]}; }
};
Inline Wv operator+(Wv A, Wv B) { return {A.X + B.X, A.Y + B.Y, A.Z + B.Z}; }
Inline Wv operator-(Wv A, Wv B) { return {A.X - B.X, A.Y - B.Y, A.Z - B.Z}; }
Inline Wv operator*(Wv A, Wf S) { return {A.X * S, A.Y * S, A.Z * S}; }
Inline Wv operator*(Wv A, Wv B) { return {A.X * B.X, A.Y * B.Y, A.Z * B.Z}; }
Inline Wf Dot(Wv A, Wv B) { return A.X * B.X + A.Y * B.Y + A.Z * B.Z; }
Inline Wv Cross(Wv A, Wv B) { return {A.Y * B.Z - A.Z * B.Y, A.Z * B.X - A.X * B.Z, A.X * B.Y - A.Y * B.X}; }
Inline Wv Select(Wi M, Wv A, Wv B) { return {Select(M, A.X, B.X), Select(M, A.Y, B.Y), Select(M, A.Z, B.Z)}; }
Inline Wv Rotate(const Mat3& M, Wv V) { return Wv(M.A) * V.X + Wv(M.B) * V.Y + Wv(M.C) * V.Z; }
} // namespace Frozen
#undef One
#undef Two
#undef Mix
#undef PickF
#undef PickI
#undef Low4
#undef High4
#undef Root4
