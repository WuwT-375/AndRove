#pragma once
#include "Jobs.hpp"
#include "Materials.hpp"
#include <cmath>
#include <vector>

namespace Frozen {

// Узоры материалов рассчитываются при запуске, поэтому в приложение не нужно класть картинки. Красный и зелёный - наклон поверхности, синий - яркость, альфа - блеск
struct Patterns {
    static constexpr int Count = 14; int Side; std::vector<uint8_t> Data; // Count слоёв Side x Side, все бесшовные
    explicit Patterns(int Side = 256) : Side(Side), Data(size_t(Side) * Side * 4 * Count) { JobPool::Shared().Run(Count, 0, [&](int L) { Layer(L); }); }
private:
    static float Dice(int X, int Y, int S) { uint32_t H = uint32_t(X) * 374761393u + uint32_t(Y) * 668265263u + uint32_t(S) * 2246822519u; H = (H ^ H >> 13) * 1274126177u; return float((H ^ H >> 16) & 0xFFFF) / 65535.f; }
    static float Noise(float X, float Y, int Px, int Py, int S) { // Плавный шум, который повторяется через Px и Py клеток
        int Ix = (int)std::floor(X), Iy = (int)std::floor(Y); float U = X - Ix, V = Y - Iy; U = U * U * (3 - 2 * U), V = V * V * (3 - 2 * V); auto At = [&](int A, int B) { return Dice(((Ix + A) % Px + Px) % Px, ((Iy + B) % Py + Py) % Py, S); };
        float A = At(0, 0), B = At(1, 0), C = At(0, 1), D = At(1, 1); return A + (B - A) * U + (C + (D - C) * U - A - (B - A) * U) * V;
    }
    static float Clouds(float X, float Y, int P, int Steps, int S) { float Sum = 0, Amp = .5f; for (int I = 0; I < Steps; ++I, P *= 2, Amp *= .5f) Sum += Noise(X * P, Y * P, P, P, S + I) * Amp; return Sum / (1 - std::pow(.5f, (float)Steps)); }
    static void Cells(float X, float Y, int P, int S, float& Near, float& Edge, float& Id) { // Ячейки Вороного: расстояние до центра, до границы и номер
        X *= P, Y *= P; int Ix = (int)std::floor(X), Iy = (int)std::floor(Y); float F1 = 9, F2 = 9; Id = 0;
        for (int A = -1; A < 2; ++A) for (int B = -1; B < 2; ++B) { int Cx = ((Ix + A) % P + P) % P, Cy = ((Iy + B) % P + P) % P; float Dx = Ix + A + .15f + .7f * Dice(Cx, Cy, S) - X, Dy = Iy + B + .15f + .7f * Dice(Cx, Cy, S + 1) - Y, D = std::sqrt(Dx * Dx + Dy * Dy); if (D < F1) F2 = F1, F1 = D, Id = Dice(Cx, Cy, S + 2); else F2 = std::min(F2, D); }
        Near = F1, Edge = F2 - F1;
    }
    void Layer(int L) {
        std::vector<float> H(size_t(Side) * Side), A(H.size()), G(H.size(), 1.f); auto Step = [](float E0, float E1, float X) { X = std::clamp((X - E0) / (E1 - E0), 0.f, 1.f); return X * X * (3 - 2 * X); }; float Bump = 1;
        for (int Y = 0; Y < Side; ++Y) for (int X = 0; X < Side; ++X) {
            float U = (X + .5f) / Side, V = (Y + .5f) / Side, N, E, I; float &Hh = H[size_t(Y) * Side + X], &Aa = A[size_t(Y) * Side + X], &Gg = G[size_t(Y) * Side + X];
            switch (Pattern(L)) {
                case Smooth: Hh = 0, Aa = 0; break;
                case Speckle: Hh = Clouds(U, V, 16, 4, 3), Aa = Clouds(U, V, 8, 5, 7) - .5f + (Noise(U * 128, V * 128, 128, 128, 5) - .5f) * .6f, Bump = 1.2f; break;
                case Blades: { float Best = 0; for (int K = 0; K < 3; ++K) { float R = K * 5.f + 1, W = Noise(U * 48 + std::sin((V * 2 + K * .3f) * 6.2831853f) * 1.5f, V * (6 + K * 2), 48, 6 + K * 2, 11 + K); Best = std::max(Best, W * (.8f + .1f * R / 5)); } Hh = Best * 1.4f, Aa = Best - .62f + (Clouds(U, V, 4, 3, 21) - .5f) * .7f, Bump = 1.6f; } break;
                case Grain: { float W = Noise(U * 3, V * 24, 3, 24, 31) + .4f * Noise(U * 6, V * 96, 6, 96, 32), R = std::sin((V * 10 + Noise(U * 2, V * 4, 2, 4, 33) * 1.2f) * 6.2831853f) * .5f + .5f; Hh = W * .4f + R * .2f, Aa = (W - .7f) * .7f + (R - .5f) * .35f; } break;
                case Cracks: { Cells(U + Noise(U * 8, V * 8, 8, 8, 40) * .03f, V + Noise(U * 8, V * 8, 8, 8, 41) * .03f, 5, 42, N, E, I); float C = Step(0, .1f, E), F = Clouds(U, V, 8, 4, 43); Hh = C * .9f + F * .5f + I * .3f, Aa = (C - 1) * .8f + (F - .5f) * .8f + (I - .5f) * .25f, Bump = 1.5f; } break;
                case Layers: { float W = V * 9 + Clouds(U, V, 3, 3, 50) * 1.6f, F = W - std::floor(W), K = Dice(((int)std::floor(W) % 9 + 9) % 9, 0, 51), T = Clouds(U, V, 16, 3, 52); Hh = Step(0, .25f, F) * .7f + K * .5f + T * .3f, Aa = (K - .5f) * .7f + (T - .5f) * .5f + (Step(0, .12f, F) - 1) * .35f; } break;
                case Bricks: { float Y1 = V * 8, X1 = U * 4 + ((int)Y1 & 1) * .5f, Fx = X1 - std::floor(X1), Fy = Y1 - std::floor(Y1), D = std::min(std::min(Fx, 1 - Fx) * 2, std::min(Fy, 1 - Fy)), M = Step(.03f, .1f, D), K = Dice((int)std::floor(X1) % 4, (int)Y1, 60), T = Clouds(U, V, 16, 3, 61); Hh = M + T * .3f, Aa = M * ((K - .5f) * .5f + (T - .5f) * .5f) + (1 - M) * .55f, Bump = 1.3f; } break;
                case Stones: Cells(U, V, 6, 70, N, E, I), Hh = Step(0, .25f, E) * 1.2f + Clouds(U, V, 16, 3, 71) * .3f, Aa = (Step(0, .14f, E) - 1) * .8f + (I - .5f) * .5f + (Clouds(U, V, 16, 3, 72) - .5f) * .4f, Bump = 1.6f; break;
                case Planks: { float Y1 = V * 4, Fy = Y1 - std::floor(Y1), X1 = U + Dice((int)Y1, 0, 80), Fx = X1 * 2 - std::floor(X1 * 2), M = Step(.01f, .04f, std::min(Fy, 1 - Fy)) * Step(.004f, .012f, std::min(Fx, 1 - Fx)), K = Dice((int)Y1, (int)std::floor(X1 * 2) % 2, 81), W = Noise(U * 4, V * 64, 4, 64, 82); Hh = M + W * .2f, Aa = (M - 1) * .9f + (K - .5f) * .35f + (W - .5f) * .5f; } break;
                case Weave: { float A1 = std::sin(U * 32 * 6.2831853f), B1 = std::sin(V * 32 * 6.2831853f); bool O = ((int)(U * 64) + (int)(V * 64)) & 1; Hh = (O ? std::fabs(A1) : std::fabs(B1)) * .8f, Aa = Hh - .5f + (Clouds(U, V, 8, 3, 90) - .5f) * .4f; } break;
                case Brushed: { float W = Noise(U * 2, V * 128, 2, 128, 100) * .6f + Noise(U * 5, V * 64, 5, 64, 101) * .4f; Hh = W * .25f, Aa = (W - .5f) * .8f, Gg = .7f + W * .6f; } break;
                case Plates: { float X1 = U * 8, Y1 = V * 8; int C = ((int)X1 + (int)Y1) & 1; float Fx = X1 - std::floor(X1) - .5f, Fy = Y1 - std::floor(Y1) - .5f, A1 = (C ? Fx + Fy : Fx - Fy) * .7071f, B1 = (C ? Fx - Fy : Fx + Fy) * .7071f, D = std::sqrt(A1 * A1 * 5.5f + B1 * B1 * 60); Hh = 1 - Step(.65f, 1, D), Aa = Hh * .3f - .1f, Bump = 1.4f; } break;
                case Veins: { float W = std::fabs(Clouds(U, V, 4, 5, 110) - .5f) * 2, T = Clouds(U, V, 8, 4, 111); W = 1 - Step(0, .22f, W); Hh = W * .15f, Aa = -W * .8f + (T - .5f) * .4f; } break;
                case Tiles: { float Fx = U * 4 - std::floor(U * 4), Fy = V * 4 - std::floor(V * 4), M = Step(.015f, .05f, std::min({Fx, 1 - Fx, Fy, 1 - Fy})), K = Dice((int)(U * 4), (int)(V * 4), 120), T = Clouds(U, V, 32, 3, 121); Hh = M + T * .15f, Aa = (M - 1) * .7f + (K - .5f) * .25f + (T - .5f) * .4f; } break;
            }
        }
        auto At = [&](int X, int Y) { return H[size_t((Y + Side) % Side) * Side + (X + Side) % Side]; }; auto Byte = [](float V) { return (uint8_t)std::clamp(V * 255 + .5f, 0.f, 255.f); }; double Mean = 0; for (float V : A) Mean += V; Mean /= (double)A.size();
        for (int Y = 0; Y < Side; ++Y) for (int X = 0; X < Side; ++X) { uint8_t* D = &Data[(size_t(L) * Side * Side + size_t(Y) * Side + X) * 4]; float K = Bump * Side / 256.f; D[0] = Byte(.5f + (At(X - 1, Y) - At(X + 1, Y)) * K), D[1] = Byte(.5f + (At(X, Y - 1) - At(X, Y + 1)) * K), D[2] = Byte(.5f + (A[size_t(Y) * Side + X] - (float)Mean) * .5f), D[3] = Byte(std::clamp(G[size_t(Y) * Side + X], 0.f, 2.f) * .5f); }
    }
};

} // namespace Frozen
