#pragma once
#include "Blinds.hpp"
#include "Classes.hpp"
#include "Gui.hpp"

namespace Frozen {

// Запасная отрисовка на процессоре: снимки карт на сервере без видеокарты, проверки, устройства без OpenGL ES 3.0. Рисует то же, что и основная: рельеф, воду, все формы, модели, картинки и интерфейс, но проще - свет только от солнца, без теней и узоров
class SoftRenderer {
public:
    float Far = 3000; int Threads = 0; struct { int Triangles = 0; float Milliseconds = 0; } Stats;
    void Draw(Game& G, Interface& U, int W, int H, uint8_t* Rgba) {
        if (W <= 0 || H <= 0 || W > 8192 || H > 8192) return; auto T0 = std::chrono::steady_clock::now(); G.Assets.Keep = true; if (G.Assets.Text.Pixels.empty()) G.Assets.Text.Reset(); Wide = W, High = H, Solid.clear(), Clear.clear(), Depth.assign(size_t(W) * H, 0.f);
        const Frame Eye = G.View->Place; const float Focal = 1 / std::tan(std::clamp(G.View->Fov, 10.f, 120.f) * .00872665f), Aspect = W / (float)H; View = Mat4::Perspective(Focal, Aspect, .5f, Far) * Mat4::View(Eye); See = Funnel(View), From = Eye.Position; const Mat3 Axes = Eye.Rotation.ToMatrix();
        const Sky& S = *G.Light; auto Sq = [](Vec3 C, float K) { return C * C * K; }; const float Day = std::clamp(std::sin((S.Hour - 6) / 12 * 3.14159265f) * 4 + .3f, .03f, 1.f); Sun = S.Sun(), SunTint = Sq(S.SunTint, S.Brightness * .85f * Day), Air = Sq(S.Ambient, 1.4f * (.15f + .85f * Day)), Mist = Sq(S.Fog, .06f + .94f * Day), Top = Sq(S.Top, .04f + .96f * Day), FogFrom = S.FogStart, FogRate = 1 / std::max(std::min(S.FogEnd, Far) - S.FogStart, 1.f);
        G.Ground.Update(G.Physics.Ground, From, Far, -1, Threads); Soil(G), Parts(G), Stickers(G); std::sort(Clear.begin(), Clear.end(), [](auto& A, auto& B) { return A.Back < B.Back; }); // Прозрачное - от дальнего к ближнему
        const int Rows = (H + Row - 1) / Row; Bins.resize(Rows * 2); for (auto& B : Bins) B.clear(); for (int K = 0; K < 2; ++K) { auto& L = K ? Clear : Solid; for (size_t I = 0; I < L.size(); ++I) for (int R = std::max(0, L[I].Y0 / Row); R <= std::min(Rows - 1, L[I].Y1 / Row); ++R) Bins[R * 2 + K].push_back((uint32_t)I); }
        U.Update(G, (float)W, (float)H); JobPool::Shared().Run(Rows, Threads, [&](int R) {
            const int A = R * Row, B = std::min(H, A + Row); std::vector<float> Tint(size_t(W) * (B - A) * 3); for (int Y = A; Y < B; ++Y) for (int X = 0; X < W; ++X) { Vec3 D = Normalize(Axes.A * ((2 * (X + .5f) / W - 1) * Aspect / Focal) + Axes.B * ((1 - 2 * (Y + .5f) / H) / Focal) - Axes.C); float K = std::clamp(D.Y * 2.2f, 0.f, 1.f); Vec3 C = Mist + (Top - Mist) * std::sqrt(K); if (Dot(D, Sun) > .9995f) C = {1, 1, .9f}; float* O = &Tint[(size_t(Y - A) * W + X) * 3]; O[0] = C.X, O[1] = C.Y, O[2] = C.Z; }
            for (uint32_t I : Bins[R * 2]) Fill<false>(Solid[I], A, B, Tint.data()); for (uint32_t I : Bins[R * 2 + 1]) Fill<true>(Clear[I], A, B, Tint.data());
            for (int Y = A; Y < B; ++Y) for (int X = 0; X < W; ++X) { const float* C = &Tint[(size_t(Y - A) * W + X) * 3]; uint8_t* O = Rgba + (size_t(Y) * W + X) * 4; for (int K = 0; K < 3; ++K) O[K] = uint8_t(std::sqrt(std::clamp(C[K], 0.f, 1.f)) * 255 + .5f); O[3] = 255; }
            for (int I = 0; I < U.Flat; ++I) Panel(G, U.Quads[I], U.Scale, A, B, Rgba);
        });
        Stats.Triangles = int(Solid.size() + Clear.size()), Stats.Milliseconds = std::chrono::duration<float, std::milli>(std::chrono::steady_clock::now() - T0).count();
    }
private:
    static constexpr int Row = 32; struct Corner { Vec3 P, C; float U = 0, V = 0; }; // Место в мире, цвет с учётом света, место на картинке
    struct Tri { float X[3], Y[3], W[3], U[3], V[3]; Vec3 C[3]; float Alpha, Back; const Image* Skin; int Y0, Y1; }; // W - единица, делённая на глубину; U и V уже умножены на неё
    int Wide = 0, High = 0; Mat4 View; Funnel See; Vec3 From, Sun, SunTint, Air, Mist, Top; float FogFrom = 0, FogRate = 0; std::vector<Tri> Solid, Clear; std::vector<float> Depth; std::vector<std::vector<uint32_t>> Bins;

    Vec3 Lit(Vec3 P, Vec3 N, Vec3 Tint, float Glow = 0) const { Vec3 C = Tint * (SunTint * std::max(0.f, Dot(N, Sun)) + Air * (.75f + .25f * N.Y) + Vec3{Glow, Glow, Glow}); float F = std::clamp((Length(P - From) - FogFrom) * FogRate, 0.f, 1.f); return C + (Mist - C) * (F * F); }
    void Add(const Corner* K, float Alpha, const Image* Skin, bool Both = false) { // Отсечь ближней плоскостью и положить в список
        struct Point { float X, Y, W, U, V; Vec3 C; } In[3], Out[4]; int N = 0; for (int I = 0; I < 3; ++I) { float C[4]; View.Apply(K[I].P, C); In[I] = {C[0], C[1], C[3], K[I].U, K[I].V, K[I].C}; } constexpr float Near = .5f;
        for (int I = 0; I < 3; ++I) { auto &A = In[I], &B = In[(I + 1) % 3]; if (A.W >= Near) Out[N++] = A; if ((A.W >= Near) != (B.W >= Near)) { float T = (Near - A.W) / (B.W - A.W); Out[N++] = {A.X + (B.X - A.X) * T, A.Y + (B.Y - A.Y) * T, Near, A.U + (B.U - A.U) * T, A.V + (B.V - A.V) * T, A.C + (B.C - A.C) * T}; } }
        for (int F = 1; F + 1 < N; ++F) { const Point* P[3] = {&Out[0], &Out[F], &Out[F + 1]}; Tri T; T.Alpha = Alpha, T.Skin = Skin, T.Back = 0; for (int I = 0; I < 3; ++I) T.W[I] = 1 / P[I]->W, T.X[I] = (P[I]->X * T.W[I] * .5f + .5f) * Wide, T.Y[I] = (.5f - P[I]->Y * T.W[I] * .5f) * High, T.U[I] = P[I]->U * T.W[I], T.V[I] = P[I]->V * T.W[I], T.C[I] = P[I]->C, T.Back += T.W[I];
            float Area = (T.X[1] - T.X[0]) * (T.Y[2] - T.Y[0]) - (T.X[2] - T.X[0]) * (T.Y[1] - T.Y[0]); if (Area > 0) { if (!Both) continue; std::swap(T.X[1], T.X[2]), std::swap(T.Y[1], T.Y[2]), std::swap(T.W[1], T.W[2]), std::swap(T.U[1], T.U[2]), std::swap(T.V[1], T.V[2]), std::swap(T.C[1], T.C[2]); } // На экране Y направлена вниз, поэтому лицевые грани идут с отрицательной площадью
            float L = std::min({T.Y[0], T.Y[1], T.Y[2]}), M = std::max({T.Y[0], T.Y[1], T.Y[2]}); if (std::fabs(Area) < 1e-6f || M < 0 || L > High || std::max({T.X[0], T.X[1], T.X[2]}) < 0 || std::min({T.X[0], T.X[1], T.X[2]}) > Wide) continue; T.Y0 = (int)std::max(L, 0.f), T.Y1 = (int)std::min(M, High - 1.f); (Alpha < .999f || (Skin && Skin->Clear) ? Clear : Solid).push_back(T); }
    }
    template <bool Blend> void Fill(const Tri& T, int A, int B, float* Tint) { // Закрасить часть треугольника в строках A..B
        const float Area = (T.X[1] - T.X[0]) * (T.Y[2] - T.Y[0]) - (T.X[2] - T.X[0]) * (T.Y[1] - T.Y[0]), I = 1 / Area; float Ex[3], Ey[3]; for (int K = 0; K < 3; ++K) { int P = (K + 1) % 3, Q = (K + 2) % 3; Ex[K] = (T.Y[P] - T.Y[Q]) * I, Ey[K] = (T.X[Q] - T.X[P]) * I; }
        for (int Y = std::max(A, T.Y0); Y <= std::min(B - 1, T.Y1); ++Y) {
            float E0[3], L = 0, R = (float)Wide; for (int K = 0; K < 3; ++K) { int P = (K + 1) % 3; E0[K] = Ex[K] * (.5f - T.X[P]) + Ey[K] * (Y + .5f - T.Y[P]); if (Ex[K] > 0) L = std::max(L, -E0[K] / Ex[K]); else if (Ex[K] < 0) R = std::min(R, -E0[K] / Ex[K]); else if (E0[K] < 0) R = -1; } // Границы строки - точно, без перебора пустых точек
            float* Z = &Depth[size_t(Y) * Wide]; float* O = Tint + size_t(Y - A) * Wide * 3; for (int X = std::max(0, (int)std::ceil(L)), E = std::min(Wide - 1, (int)std::ceil(R) - 1); X <= E; ++X) {
                float a = E0[0] + Ex[0] * X, b = E0[1] + Ex[1] * X, c = E0[2] + Ex[2] * X, W = T.W[0] * a + T.W[1] * b + T.W[2] * c; if (W <= Z[X]) continue; Vec3 C = T.C[0] * a + T.C[1] * b + T.C[2] * c; float Alpha = T.Alpha;
                if (T.Skin) { const Image& S = *T.Skin; float Q = 1 / W, U = (T.U[0] * a + T.U[1] * b + T.U[2] * c) * Q, V = (T.V[0] * a + T.V[1] * b + T.V[2] * c) * Q; const uint8_t* P = &S.Data[(size_t(std::min(int((V - std::floor(V)) * S.Height), S.Height - 1)) * S.Width + std::min(int((U - std::floor(U)) * S.Width), S.Width - 1)) * 4]; constexpr float N = 1 / 65025.f; C = C * Vec3{P[0] * P[0] * N, P[1] * P[1] * N, P[2] * P[2] * N}, Alpha *= P[3] / 255.f; }
                float* D = O + X * 3; if (Blend) D[0] += (C.X - D[0]) * Alpha, D[1] += (C.Y - D[1]) * Alpha, D[2] += (C.Z - D[2]) * Alpha; else Z[X] = W, D[0] = C.X, D[1] = C.Y, D[2] = C.Z;
            }
        }
    }
    void Soil(Game& G) { // Рельеф и вода
        const Vec3 Sea = Vec3{G.Land->Water.R, G.Land->Water.G, G.Land->Water.B}; for (Patch* P : G.Ground.Shown) { if (!See.Sees(P->Low, P->High)) continue; const int Dry = P->Land + P->Skirt; for (int I = 0; I + 2 < (int)P->Index.size(); I += 3) { const bool Wet = I >= Dry; Corner K[3]; for (int J = 0; J < 3; ++J) { auto& V = P->Vertices[P->Index[I + J]]; K[J].P = P->Place(V); Vec3 C = Wet ? Sea : Materials[V.M[V.Corner]].Color; K[J].C = Lit(K[J].P, Patch::Normal(V), C * C); } Add(K, Wet ? 1 - G.Land->Clear * .6f : 1, nullptr, Wet); } }
    }
    static const std::vector<Corner>& Ball() { static const auto All = [] { std::vector<Corner> V; auto At = [](int Y, int X) { float A = Y * .3926991f, B = X * .5235988f; Vec3 N{std::sin(A) * std::cos(B), std::cos(A), std::sin(A) * std::sin(B)}; return Corner{N * .5f, N}; }; for (int Y = 0; Y < 8; ++Y) for (int X = 0; X < 12; ++X) { for (auto [A, B] : {std::pair{Y, X}, {Y, X + 1}, {Y + 1, X + 1}, {Y, X}, {Y + 1, X + 1}, {Y + 1, X}}) V.push_back(At(A, B)); } return V; }(); return All; }
    const Image* Skin(Game& G, int Id) const { return Id > 0 && Id < (int)G.Assets.Pictures.size() && !G.Assets.Pictures[Id]->Data.Data.empty() ? &G.Assets.Pictures[Id]->Data : nullptr; }
    void Parts(Game& G) {
        const World& W = G.Physics; for (int Id : W.Ids()) {
            const Body& B = W[Id]; float Hide = std::max(B.Transparency, 0.f); if (Part* P = G.Of(Id)) Hide = 1 - (1 - Hide) * (1 - std::clamp(P->Hidden, 0.f, 1.f)); float Away = Length(B.Place - From); if (Hide > .99f || !See.Sees(B.Place, B.Radius) || Away > Far || B.Radius * High < Away) continue; // Меньше точки не рисуем
            const Vec3 Tint = B.Color * B.Color, Shrink = Inverse(Max(B.Size, {1e-4f, 1e-4f, 1e-4f})); const float Glow = Materials[B.Material].Glow; Corner K[3]; auto Put = [&](int I, Vec3 P, Vec3 N, float U = 0, float V = 0) { K[I] = {B.Place + B.Basis * (P * B.Size), Lit(B.Place + B.Basis * (P * B.Size), Normalize(B.Basis * (N * Shrink)), Tint, Glow), U, V}; };
            if (B.Kind == Shape::Hull && B.Model > 0 && B.Model < (int)G.Assets.Models.size() && G.Assets.Models[B.Model]->Ready && !G.Assets.Models[B.Model]->Data.Empty()) {
                auto& M = *G.Assets.Models[B.Model]; const float Seen = B.Radius / std::max(Away, 1.f) * High; size_t L = 0; while (L + 1 < M.Data.Levels.size() && M.Data.Levels[L + 1].Error * Seen < 1.5f) ++L;
                for (auto& Q : M.Data.Levels[L].Parts) { const Image* S = Skin(G, B.Skin ? B.Skin : Q.Picture >= 0 && Q.Picture < (int)M.Skins.size() ? M.Skins[Q.Picture] : 0); Vec3 Own = B.Skin ? Vec3{1, 1, 1} : Q.Color * Q.Color; for (int I = Q.From; I + 2 < Q.From + Q.Count; I += 3) { for (int J = 0; J < 3; ++J) { auto& V = M.Data.Vertices[M.Data.Levels[L].Index[I + J]]; Put(J, V.P, V.N, V.U, V.V); K[J].C = K[J].C * Own; } Add(K, (1 - Hide) * Q.Alpha, S); } }
            } else if (B.Kind == Shape::Sphere) { auto& V = Ball(); for (size_t I = 0; I < V.size(); I += 3) { for (int J = 0; J < 3; ++J) Put(J, V[I + J].P, V[I + J].C); Add(K, 1 - Hide, nullptr); } }
            else { const Hull& H = Hull::Get(B.Kind == Shape::Hull ? Shape::Box : B.Kind); for (size_t F = 0; F < H.Normals.size(); ++F) for (int E = H.Start[F] + 1; E + 1 < H.Start[F + 1]; ++E) { Put(0, H.Points[H.Index[H.Start[F]]], H.Normals[F]), Put(1, H.Points[H.Index[E]], H.Normals[F]), Put(2, H.Points[H.Index[E + 1]], H.Normals[F]); Add(K, 1 - Hide, nullptr); } }
        }
    }
    void Stickers(Game& G) { // Картинки на гранях
        for (Decal* D : G.Decals) { auto* P = D->Parent() && D->Parent()->IsA("BasePart") ? static_cast<Part*>(D->Parent()) : nullptr; const Image* S = Skin(G, D->Skin); if (!P || P->Body < 0 || !S || D->Transparency > .99f) continue; const Body& B = G.Physics[P->Body]; if (!See.Sees(B.Place, B.Radius)) continue;
            Vec3 N = FacingAxis(D->Side), Up = std::fabs(N.Y) > .5f ? Vec3{0, 0, -N.Y} : Vec3{0, 1, 0}, X = Cross(Up, N); float Wx = std::fabs(Dot(X, B.Size)), Wy = std::fabs(Dot(Up, B.Size)), Tu = D->TileU > 0 ? Wx / D->TileU : 1, Tv = D->TileV > 0 ? Wy / D->TileV : 1; Vec3 T = Vec3{D->Tint.R, D->Tint.G, D->Tint.B}; Corner C[4]; // Ось X грани смотрит вправо от зрителя
            for (int I = 0; I < 4; ++I) { float U = float(I == 1 || I == 2), V = float(I >= 2); Vec3 Q = (N * .5f + X * (U - .5f) + Up * (.5f - V)) * B.Size + N * .02f; Vec3 At = B.Place + B.Basis * Q; C[I] = {At, Lit(At, B.Basis * N, T * T), U * Tu, V * Tv}; } Corner A[3] = {C[0], C[2], C[1]}, E[3] = {C[0], C[3], C[2]}; Add(A, 1 - D->Transparency, S, true), Add(E, 1 - D->Transparency, S, true); }
    }
    void Panel(Game& G, const Interface::Quad& Q, float Scale, int A, int B, uint8_t* Rgba) { // Прямоугольник интерфейса: по тем же правилам, что и в шейдере
        const Image* S = Skin(G, Q.Skin); if (Q.Skin && !S) return; const float Co = std::cos(Q.Turn), Si = std::sin(Q.Turn), Hx = Q.At.W / 2, Hy = Q.At.H / 2, Mx = Q.At.X + Hx, My = Q.At.Y + Hy; float X0 = Q.At.X, X1 = Q.At.X + Q.At.W, Y0 = Q.At.Y, Y1 = Q.At.Y + Q.At.H; if (Q.Turn) { float R = std::hypot(Hx, Hy), Dx = Mx - Q.Mid.X, Dy = My - Q.Mid.Y, Cx = Q.Mid.X + Dx * Co - Dy * Si, Cy = Q.Mid.Y + Dx * Si + Dy * Co; X0 = Cx - R, X1 = Cx + R, Y0 = Cy - R, Y1 = Cy + R; }
        const auto& L = G.Assets.Text.Pixels; const int Side = Letters::Side; for (int Y = std::max(A, (int)std::floor(Y0 * Scale)); Y < std::min(B, (int)std::ceil(Y1 * Scale)); ++Y) for (int X = std::max(0, (int)std::floor(X0 * Scale)); X < std::min(Wide, (int)std::ceil(X1 * Scale)); ++X) {
            float Px = (X + .5f) / Scale, Py = (Y + .5f) / Scale; if (Q.Turn) { float Dx = Px - Q.Mid.X, Dy = Py - Q.Mid.Y; Px = Q.Mid.X + Dx * Co + Dy * Si, Py = Q.Mid.Y - Dx * Si + Dy * Co; } if (Px < Q.At.X || Py < Q.At.Y || Px >= Q.At.X + Q.At.W || Py >= Q.At.Y + Q.At.H || Px < Q.Clip.X || Py < Q.Clip.Y || Px > Q.Clip.Right() || Py > Q.Clip.Bottom()) continue;
            float U = Q.U0 + (Q.U1 - Q.U0) * (Px - Q.At.X) / Q.At.W, V = Q.V0 + (Q.V1 - Q.V0) * (Py - Q.At.Y) / Q.At.H, C[4]; for (int K = 0; K < 4; ++K) C[K] = float(Q.Tint >> K * 8 & 255) / 255; if (S) { const uint8_t* P = &S->Data[(size_t(std::clamp(int(V * S->Height), 0, S->Height - 1)) * S->Width + std::clamp(int(U * S->Width), 0, S->Width - 1)) * 4]; for (int K = 0; K < 4; ++K) C[K] *= P[K] / 255.f; }
            else { float Fx = std::clamp(U * Side - .5f, 0.f, Side - 1.001f), Fy = std::clamp(V * Side - .5f, 0.f, Side - 1.001f); int Ix = (int)Fx, Iy = (int)Fy; Fx -= Ix, Fy -= Iy; const uint8_t* P = &L[size_t(Iy) * Side + Ix]; C[3] *= ((P[0] * (1 - Fx) + P[1] * Fx) * (1 - Fy) + (P[Side] * (1 - Fx) + P[Side + 1] * Fx) * Fy) / 255; }
            if (Q.Round > 0 || Q.Rim > 0) { float Dx = std::fabs(Px - Mx) - Hx + Q.Round, Dy = std::fabs(Py - My) - Hy + Q.Round, R = std::min(std::max(Dx, Dy), 0.f) + std::hypot(std::max(Dx, 0.f), std::max(Dy, 0.f)) - Q.Round; C[3] *= std::clamp(.5f - R * Scale, 0.f, 1.f); if (Q.Rim > 0) C[3] *= std::clamp((R + Q.Rim) * Scale + .5f, 0.f, 1.f); }
            uint8_t* O = Rgba + (size_t(Y) * Wide + X) * 4; for (int K = 0; K < 3; ++K) O[K] = uint8_t(O[K] + (C[K] * 255 - O[K]) * C[3] + .5f);
        }
    }
};

} // namespace Frozen
