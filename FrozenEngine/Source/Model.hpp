#pragma once
#include "Image.hpp"
#include "Shapes.hpp"
#include <array>
#include <map>
#include <string>
#include <string_view>
#include <unordered_map>

namespace Frozen {

struct Mesh { // Загруженная модель. Вершины приведены к кубу -0.5..0.5, размер задаёт объект
    struct Vertex { Vec3 P, N; float U = 0, V = 0; };
    struct Part { int From = 0, Count = 0, Picture = -1; Vec3 Color{1, 1, 1}; float Alpha = 1; }; // Кусок со своим цветом и картинкой из Pictures
    struct Level { std::vector<uint32_t> Index; std::vector<Part> Parts; float Error = 0; }; // Error - на сколько уровень отличается от исходного, в долях размера модели
    std::vector<Vertex> Vertices; std::vector<Level> Levels; std::vector<Image> Pictures; Vec3 Size{1, 1, 1}; std::shared_ptr<const Hull> Shell; // Size - исходный размер, Shell - выпуклая оболочка для столкновений
    bool Empty() const { return Levels.empty(); }
    size_t Bytes() const { size_t S = Vertices.capacity() * sizeof(Vertex); for (auto& L : Levels) S += L.Index.capacity() * 4; for (auto& P : Pictures) S += P.Data.capacity(); return S; }

    bool Bare = false; // Bare - без картинки: только размер и форма для столкновений
    void Hollowed() { std::vector<Vertex>().swap(Vertices), std::vector<Level>().swap(Levels), std::vector<Image>().swap(Pictures), Bare = true; } // swap, а не = {}: иначе память останется занятой
    static bool Load(const uint8_t* Data, size_t Size, Mesh& Out, bool Bare = false) { Out = {}, Out.Bare = Bare; return (Size > 20 && !std::memcmp(Data, "glTF", 4) ? Out.LoadGlb(Data, Size) : Out.LoadObj({(const char*)Data, Size})) && Out.Finish(); }
    bool Finish() { // Нормали, размер, уровни детализации и оболочка
        if (Levels.empty() || Levels[0].Index.empty() || Vertices.empty()) return false;
        Level& L = Levels[0]; for (uint32_t I : L.Index) if (I >= Vertices.size()) return false;
        if (L.Parts.empty()) L.Parts.push_back({0, (int)L.Index.size()});
        Vec3 Low{1e30f, 1e30f, 1e30f}, High = -Low; auto Fit = [](float X, float Most) { return std::isfinite(X) && std::fabs(X) < Most; }; for (auto& V : Vertices) { if (!Fit(V.P.X, 1e6f) || !Fit(V.P.Y, 1e6f) || !Fit(V.P.Z, 1e6f)) V.P = {}; if (!Fit(V.N.X, 10) || !Fit(V.N.Y, 10) || !Fit(V.N.Z, 10)) V.N = {}; if (!Fit(V.U, 1e4f) || !Fit(V.V, 1e4f)) V.U = V.V = 0; Low = Min(Low, V.P), High = Max(High, V.P); }
        Size = Max(High - Low, {1e-4f, 1e-4f, 1e-4f}); Vec3 Mid = (Low + High) / 2, Inv = Inverse(Size);
        std::vector<Vec3> Sum(Vertices.size()); for (size_t I = 0; I + 2 < L.Index.size(); I += 3) { uint32_t A = L.Index[I], B = L.Index[I + 1], C = L.Index[I + 2]; Vec3 N = Cross(Vertices[B].P - Vertices[A].P, Vertices[C].P - Vertices[A].P); Sum[A] += N, Sum[B] += N, Sum[C] += N; }
        for (size_t I = 0; I < Vertices.size(); ++I) { Vertex& V = Vertices[I]; V.N = Dot(V.N, V.N) > .1f ? Normalize(V.N) : Dot(Sum[I], Sum[I]) > 0 ? Normalize(Sum[I]) : Vec3{0, 1, 0}, V.P = (V.P - Mid) * Inv; }
        std::vector<Vec3> Cloud; for (auto& V : Vertices) Cloud.push_back(V.P); Shell = Hull::Wrap(Cloud);
        if (Bare) { Hollowed(); return true; }
        for (int K = 0; K < 3 && Levels.back().Index.size() > 120; ++K) { Level N = Simplify(Levels.back(), Levels.back().Index.size() / 3 / 4); if (N.Index.size() > Levels.back().Index.size() * 3 / 4) break; Levels.push_back(std::move(N)); } // Каждый следующий уровень вчетверо легче
        return true;
    }

    Level Simplify(const Level& From, size_t Goal) const { // Схлопывание рёбер по квадрикам ошибки: вершина переезжает в соседнюю, если поверхность почти не меняется
        struct Quadric { double A[10] = {}; void Add(Vec3 N, double D, double W) { const double V[4] = {N.X, N.Y, N.Z, D}; int K = 0; for (int I = 0; I < 4; ++I) for (int J = I; J < 4; ++J) A[K++] += V[I] * V[J] * W; } double At(Vec3 P) const { double X = P.X, Y = P.Y, Z = P.Z; return A[0] * X * X + 2 * A[1] * X * Y + 2 * A[2] * X * Z + 2 * A[3] * X + A[4] * Y * Y + 2 * A[5] * Y * Z + 2 * A[6] * Y + A[7] * Z * Z + 2 * A[8] * Z + A[9]; } };
        struct Place { size_t operator()(const std::array<int, 3>& K) const { return size_t(K[0]) * 73856093u ^ size_t(K[1]) * 19349663u ^ size_t(K[2]) * 83492791u; } };
        std::vector<int> Weld(Vertices.size()); std::unordered_map<std::array<int, 3>, int, Place> Seen; // Вершины в одной точке (швы текстуры) двигаются вместе
        for (size_t I = 0; I < Vertices.size(); ++I) { Vec3 P = Vertices[I].P; Weld[I] = Seen.emplace(std::array<int, 3>{int(std::lround(P.X * 8192)), int(std::lround(P.Y * 8192)), int(std::lround(P.Z * 8192))}, (int)I).first->second; }
        struct Face { uint32_t V[3]; int Part; }; std::vector<Face> Faces; for (int K = 0; K < (int)From.Parts.size(); ++K) for (int I = From.Parts[K].From; I + 2 < From.Parts[K].From + From.Parts[K].Count; I += 3) Faces.push_back({{From.Index[I], From.Index[I + 1], From.Index[I + 2]}, K});
        std::vector<Quadric> Q(Vertices.size()); std::unordered_map<uint64_t, int> Rim; auto Of = [&](uint32_t V) { return Vertices[Weld[V]].P; }; auto Pair = [](uint64_t A, uint64_t B) { return A < B ? A << 32 | B : B << 32 | A; };
        for (auto& F : Faces) { Vec3 A = Of(F.V[0]), N = Cross(Of(F.V[1]) - A, Of(F.V[2]) - A); double W = Length(N); if (W < 1e-12) continue; N = N * float(1 / W); for (uint32_t V : F.V) Q[Weld[V]].Add(N, -Dot(N, A), W); for (int I = 0; I < 3; ++I) ++Rim[Pair(Weld[F.V[I]], Weld[F.V[(I + 1) % 3]])]; }
        for (auto& F : Faces) for (int I = 0; I < 3; ++I) if (int A = Weld[F.V[I]], B = Weld[F.V[(I + 1) % 3]]; Rim[Pair(A, B)] == 1) { Vec3 P = Of(A), E = Of(B) - P, N = Cross(E, Cross(E, Of(F.V[(I + 2) % 3]) - P)); double W = Dot(E, E); if (Dot(N, N) < 1e-20f) continue; N = Normalize(N); for (int V : {A, B}) Q[V].Add(N, -Dot(N, P), W * 4); } // Открытые края держим на месте
        double Worst = 0;
        for (int Pass = 0; Pass < 24 && Faces.size() > Goal; ++Pass) {
            struct Edge { double Cost; int A, B; }; std::vector<Edge> Edges; std::vector<std::vector<int>> Around(Vertices.size()); std::unordered_map<uint64_t, char> Once;
            for (int I = 0; I < (int)Faces.size(); ++I) for (int K = 0; K < 3; ++K) { int A = Weld[Faces[I].V[K]], B = Weld[Faces[I].V[(K + 1) % 3]]; Around[A].push_back(I); if (A == B || !Once.emplace(Pair(A, B), 1).second) continue; double Ab = Q[A].At(Vertices[B].P) + Q[B].At(Vertices[B].P), Ba = Q[A].At(Vertices[A].P) + Q[B].At(Vertices[A].P); double Small = Dot(Vertices[A].P - Vertices[B].P, Vertices[A].P - Vertices[B].P) * 1e-6; Edges.push_back(Ab <= Ba ? Edge{Ab + Small, A, B} : Edge{Ba + Small, B, A}); }
            std::sort(Edges.begin(), Edges.end(), [](auto& X, auto& Y) { return X.Cost < Y.Cost; });
            std::vector<char> Busy(Vertices.size()); size_t Gone = 0, Before = Faces.size(), Quota = std::max<size_t>((Before - Goal) , 8); std::vector<int> To(Vertices.size(), -1);
            for (auto& E : Edges) { // A переезжает в B
                if (Gone >= Quota) break;
                if (Busy[E.A] || Busy[E.B]) continue;
                bool Bad = false; for (int I : Around[E.A]) { Vec3 P[3], S[3]; bool Dies = false; for (int K = 0; K < 3; ++K) { int V = Weld[Faces[I].V[K]]; P[K] = Vertices[V].P, S[K] = V == E.A ? Vertices[E.B].P : P[K], Dies |= V == E.B; } if (Dies) continue; Vec3 N = Cross(P[1] - P[0], P[2] - P[0]), M = Cross(S[1] - S[0], S[2] - S[0]); if (Dot(N, M) < .2f * Length(N) * Length(M)) { Bad = true; break; } }
                if (Bad) continue;
                To[E.A] = E.B, Worst = std::max(Worst, E.Cost); for (auto [X, Y] : {std::pair{E.A, 0}, {E.B, 0}}) for (int I : Around[X]) for (uint32_t V : Faces[I].V) Busy[Weld[V]] = 1;
                for (int K = 0; K < 10; ++K) Q[E.B].A[K] += Q[E.A].A[K];
                Gone += 2;
            }
            if (!Gone) break;
            std::vector<Face> Left; for (auto F : Faces) {
                for (uint32_t& V : F.V) if (int T = To[Weld[V]]; T >= 0) { uint32_t Best = (uint32_t)T; float Near = 1e30f; for (int I : Around[T]) for (uint32_t C : Faces[I].V) if (Weld[C] == T) { const Vertex &X = Vertices[C], &Y = Vertices[V]; float D = std::fabs(X.U - Y.U) + std::fabs(X.V - Y.V) + 1 - Dot(X.N, Y.N); if (D < Near) Near = D, Best = C; } V = Best; } // Из совпадающих вершин берём ту, что ближе по текстуре
                if (int A = Weld[F.V[0]], B = Weld[F.V[1]], C = Weld[F.V[2]]; A != B && B != C && A != C) Left.push_back(F);
            }
            Faces.swap(Left); if (Faces.size() == Before) break;
        }
        Level Out; Out.Error = From.Error + (float)std::sqrt(std::max(Worst, 0.)); for (int K = 0; K < (int)From.Parts.size(); ++K) { Part P = From.Parts[K]; P.From = (int)Out.Index.size(); for (auto& F : Faces) if (F.Part == K) Out.Index.insert(Out.Index.end(), F.V, F.V + 3); P.Count = (int)Out.Index.size() - P.From; if (P.Count) Out.Parts.push_back(P); }
        return Out;
    }

private:
    bool LoadObj(std::string_view Text) { // v, vt, vn, f. Каждая группа материала - отдельная часть
        std::vector<Vec3> P, N; std::vector<std::pair<float, float>> T; std::map<std::array<int, 3>, uint32_t> Seen; Level L; const char *C = Text.data(), *End = C + Text.size(); char Buf[64];
        auto Skip = [&] { while (C < End && (*C == ' ' || *C == '\t' || *C == '\r')) ++C; }; auto Number = [&] { Skip(); int K = 0; while (C < End && K < 63 && (std::isdigit((unsigned char)*C) || *C == '-' || *C == '+' || *C == '.' || *C == 'e' || *C == 'E')) Buf[K++] = *C++; Buf[K] = 0; return (float)std::atof(Buf); };
        auto Whole = [&](int& V) { bool Neg = C < End && *C == '-'; if (Neg) ++C; if (C >= End || !std::isdigit((unsigned char)*C)) return false; int64_t X = 0; while (C < End && std::isdigit((unsigned char)*C)) X = std::min<int64_t>(X * 10 + (*C++ - '0'), 1 << 30); V = int(Neg ? -X : X); return true; };
        while (C < End) {
            Skip(); const char* W = C; while (C < End && *C != ' ' && *C != '\t' && *C != '\n' && *C != '\r') ++C; std::string_view Word(W, C - W);
            if (Word == "v") { float X = Number(), Y = Number(), Z = Number(); P.push_back({X, Y, Z}); } else if (Word == "vn") { float X = Number(), Y = Number(), Z = Number(); N.push_back({X, Y, Z}); } else if (Word == "vt") { float U = Number(), V = Number(); T.push_back({U, 1 - V}); }
            else if (Word == "usemtl") { if (!L.Index.empty()) { int From = L.Parts.empty() ? 0 : L.Parts.back().From + L.Parts.back().Count; if ((int)L.Index.size() > From) L.Parts.push_back({From, (int)L.Index.size() - From}); } }
            else if (Word == "f") {
                uint32_t First = 0, Last = 0; int Count = 0;
                for (;;) {
                    Skip(); int I[3] = {0, 0, 0}; if (!Whole(I[0])) break; if (C < End && *C == '/') { ++C; Whole(I[1]); if (C < End && *C == '/') ++C, Whole(I[2]); }
                    const int Size[3] = {(int)P.size(), (int)T.size(), (int)N.size()}; for (int K = 0; K < 3; ++K) { if (I[K] < 0) I[K] += Size[K] + 1; if (I[K] < 0 || I[K] > Size[K]) return false; } if (!I[0]) return false;
                    auto [It, New] = Seen.emplace(std::array<int, 3>{I[0], I[1], I[2]}, (uint32_t)Vertices.size()); if (New) { Vertex V; V.P = P[I[0] - 1]; if (I[1]) V.U = T[I[1] - 1].first, V.V = T[I[1] - 1].second; if (I[2]) V.N = N[I[2] - 1]; Vertices.push_back(V); }
                    if (Count > 1) L.Index.insert(L.Index.end(), {First, Last, It->second}); if (!Count++) First = It->second; Last = It->second;
                }
            }
            while (C < End && *C != '\n') ++C;
            ++C;
        }
        if (!L.Parts.empty()) if (int From = L.Parts.back().From + L.Parts.back().Count; (int)L.Index.size() > From) L.Parts.push_back({From, (int)L.Index.size() - From});
        Levels.push_back(std::move(L)); return true;
    }

    struct Json { // Небольшой разбор JSON для glTF
        enum Type { Null, Flag, Number, Text, List, Object } Kind = Null; double N = 0; std::string S; std::vector<Json> Items; std::vector<std::string> Names;
        const Json& operator[](std::string_view K) const { static const Json None; for (size_t I = 0; I < Names.size(); ++I) if (Names[I] == K) return Items[I]; return None; }
        const Json& operator[](size_t I) const { static const Json None; return Kind == List && I < Items.size() ? Items[I] : None; }
        int Int(int Else = -1) const { return Kind == Number && std::fabs(N) < 2e9 ? (int)N : Else; } float Float(float Else) const { return Kind == Number ? (float)N : Else; }
        static bool Parse(const char*& C, const char* E, Json& Out, int Depth = 0) {
            auto Space = [&] { while (C < E && (*C == ' ' || *C == '\n' || *C == '\r' || *C == '\t')) ++C; }; Space(); if (C >= E || Depth > 64) return false;
            auto String = [&](std::string& S) { if (C >= E || *C != '"') return false; for (++C; C < E && *C != '"'; ++C) { if (*C == '\\' && ++C < E) { if (*C == 'u') { C += 4; S += '?'; continue; } S += *C == 'n' ? '\n' : *C == 't' ? '\t' : *C; } else S += *C; } return C++ < E; };
            if (*C == '{' || *C == '[') { bool O = *C++ == '{'; Out.Kind = O ? Object : List; for (Space(); C < E && *C != (O ? '}' : ']'); Space()) { if (*C == ',') { ++C; continue; } if (O) { std::string K; if (!String(K)) return false; Space(); if (C >= E || *C++ != ':') return false; Out.Names.push_back(std::move(K)); } if (!Parse(C, E, Out.Items.emplace_back(), Depth + 1)) return false; } return C++ < E; }
            if (*C == '"') { Out.Kind = Text; return String(Out.S); }
            if (E - C >= 4 && !std::memcmp(C, "true", 4)) { Out.Kind = Flag, Out.N = 1, C += 4; return true; } if (E - C >= 5 && !std::memcmp(C, "false", 5)) { Out.Kind = Flag, C += 5; return true; } if (E - C >= 4 && !std::memcmp(C, "null", 4)) { C += 4; return true; }
            char B[40]; int K = 0; while (C < E && K < 39 && (std::isdigit((unsigned char)*C) || *C == '-' || *C == '+' || *C == '.' || *C == 'e' || *C == 'E')) B[K++] = *C++; B[K] = 0; Out.Kind = Number, Out.N = std::atof(B); return K > 0;
        }
    };
    bool LoadGlb(const uint8_t* D, size_t Size) { // glTF в одном файле: узлы, треугольники, цвета и встроенные картинки
        auto U32 = [&](size_t I) { uint32_t V; std::memcpy(&V, D + I, 4); return V; }; size_t Jl = U32(12); if (20 + Jl > Size) return false;
        Json J; const char* C = (const char*)D + 20; if (!Json::Parse(C, (const char*)D + 20 + Jl, J)) return false;
        const uint8_t* Bin = nullptr; size_t Bl = 0; if (28 + Jl <= Size) Bl = std::min<size_t>(U32(20 + Jl), Size - 28 - Jl), Bin = D + 28 + Jl;
        struct Span { const uint8_t* P = nullptr; size_t Count = 0, Step = 0; int Type = 0, Width = 0; bool Norm = false; };
        auto View = [&](int I, size_t Off, const uint8_t*& P, size_t& Len) { const Json& V = J["bufferViews"][(size_t)I]; if (I < 0 || V.Kind != Json::Object || V["buffer"].Int(0)) return false; size_t From = V["byteOffset"].Int(0) + Off, Whole = V["byteLength"].Int(0); if (Off > Whole || From > Bl || Whole - Off > Bl - From) return false; P = Bin + From, Len = Whole - Off; return true; };
        auto Access = [&](int I) { Span S; const Json& A = J["accessors"][(size_t)I]; if (I < 0 || A.Kind != Json::Object) return S; const std::string& T = A["type"].S; S.Width = T == "SCALAR" ? 1 : T == "VEC2" ? 2 : T == "VEC3" ? 3 : T == "VEC4" ? 4 : 0, S.Type = A["componentType"].Int(0), S.Norm = A["normalized"].N > 0; int B = S.Type == 5126 || S.Type == 5125 ? 4 : S.Type == 5123 || S.Type == 5122 ? 2 : S.Type == 5121 || S.Type == 5120 ? 1 : 0; size_t N = std::max(A["count"].Int(0), 0), Len = 0; int Bv = A["bufferView"].Int(); const uint8_t* P; if (!B || !S.Width || !N || !View(Bv, std::max(A["byteOffset"].Int(0), 0), P, Len)) return S; S.Step = J["bufferViews"][(size_t)Bv]["byteStride"].Int(0); if (!S.Step) S.Step = size_t(B) * S.Width; if ((N - 1) * S.Step + size_t(B) * S.Width > Len) return S; S.P = P, S.Count = N; return S; };
        auto Get = [](const Span& S, size_t I, int K) { const uint8_t* P = S.P + I * S.Step; float V = 0; if (S.Type == 5126) std::memcpy(&V, P + K * 4, 4); else if (S.Type == 5125) { uint32_t U; std::memcpy(&U, P + K * 4, 4); V = (float)U; } else if (S.Type == 5123) { uint16_t U; std::memcpy(&U, P + K * 2, 2); V = S.Norm ? U / 65535.f : U; } else if (S.Type == 5122) { int16_t U; std::memcpy(&U, P + K * 2, 2); V = S.Norm ? U / 32767.f : U; } else if (S.Type == 5121) V = S.Norm ? P[K] / 255.f : P[K]; else V = S.Norm ? (int8_t)P[K] / 127.f : (int8_t)P[K]; return V; };
        std::vector<int> Picture; for (auto& I : J["images"].Items) { const uint8_t* P; size_t N; Image M; int At = -1; if (!Bare && View(I["bufferView"].Int(), 0, P, N) && Image::Load(P, N, M)) At = (int)Pictures.size(), Pictures.push_back(std::move(M)); Picture.push_back(At); }
        struct Grid { Vec3 X{1, 0, 0}, Y{0, 1, 0}, Z{0, 0, 1}, O; Vec3 Turn(Vec3 V) const { return X * V.X + Y * V.Y + Z * V.Z; } }; Level L; int Budget = 100000; 
        auto Walk = [&](auto&& Self, int I, const Grid& Up, int Depth) -> void {
            const Json& N = J["nodes"][(size_t)I]; if (I < 0 || N.Kind != Json::Object || Depth > 64 || --Budget < 0) return; Grid M;
            if (auto& A = N["matrix"]; A.Items.size() == 16) { auto V = [&](int K) { return Vec3{A[(size_t)K].Float(0), A[(size_t)K + 1].Float(0), A[(size_t)K + 2].Float(0)}; }; M = {V(0), V(4), V(8), V(12)}; }
            else { auto &T = N["translation"], &R = N["rotation"], &S = N["scale"]; Quat Q = Quat{R[(size_t)0].Float(0), R[(size_t)1].Float(0), R[(size_t)2].Float(0), R[(size_t)3].Float(1)}.Unit(); Mat3 W = Q.ToMatrix(); M = {W.A * S[(size_t)0].Float(1), W.B * S[(size_t)1].Float(1), W.C * S[(size_t)2].Float(1), {T[(size_t)0].Float(0), T[(size_t)1].Float(0), T[(size_t)2].Float(0)}}; }
            Grid G{Up.Turn(M.X), Up.Turn(M.Y), Up.Turn(M.Z), Up.Turn(M.O) + Up.O}; bool Mirror = Dot(Cross(G.X, G.Y), G.Z) < 0; Vec3 Cx = Cross(G.Y, G.Z), Cy = Cross(G.Z, G.X), Cz = Cross(G.X, G.Y); float Sg = Mirror ? -1.f : 1.f;
            for (auto& R : J["meshes"][(size_t)std::max(N["mesh"].Int(), 0)]["primitives"].Items) {
                if (N["mesh"].Int() < 0 || R["mode"].Int(4) != 4) continue;
                auto& A = R["attributes"]; Span P = Access(A["POSITION"].Int()), Nn = Access(A["NORMAL"].Int()), T = Access(A["TEXCOORD_0"].Int()), Ix = Access(R["indices"].Int()); if (!P.P || P.Width != 3) continue; if (Vertices.size() + P.Count > (1u << 24)) return;
                uint32_t Base = (uint32_t)Vertices.size(); for (size_t K = 0; K < P.Count; ++K) { Vertex V; V.P = G.Turn({Get(P, K, 0), Get(P, K, 1), Get(P, K, 2)}) + G.O; if (Nn.P && Nn.Width == 3 && K < Nn.Count) V.N = (Cx * Get(Nn, K, 0) + Cy * Get(Nn, K, 1) + Cz * Get(Nn, K, 2)) * Sg; if (T.P && T.Width == 2 && K < T.Count) V.U = Get(T, K, 0), V.V = Get(T, K, 1); Vertices.push_back(V); }
                Part Q; Q.From = (int)L.Index.size(); size_t Count = Ix.P ? Ix.Count : P.Count; for (size_t K = 0; K + 2 < Count; K += 3) { uint32_t I3[3]; for (int E = 0; E < 3; ++E) { I3[E] = Ix.P ? (uint32_t)Get(Ix, K + E, 0) : uint32_t(K + E); if (I3[E] >= P.Count) I3[E] = 0; } if (Mirror) std::swap(I3[1], I3[2]); for (uint32_t V : I3) L.Index.push_back(Base + V); }
                Q.Count = (int)L.Index.size() - Q.From; auto& Pb = J["materials"][(size_t)std::max(R["material"].Int(), 0)]["pbrMetallicRoughness"]; if (R["material"].Int() >= 0) { auto& F = Pb["baseColorFactor"]; if (F.Items.size() == 4) Q.Color = {F[(size_t)0].Float(1), F[(size_t)1].Float(1), F[(size_t)2].Float(1)}, Q.Alpha = F[(size_t)3].Float(1); int Tx = Pb["baseColorTexture"]["index"].Int(); if (Tx >= 0) if (int S = J["textures"][(size_t)Tx]["source"].Int(); S >= 0 && S < (int)Picture.size()) Q.Picture = Picture[S]; }
                if (Q.Count) L.Parts.push_back(Q);
            }
            for (auto& K : N["children"].Items) Self(Self, K.Int(), G, Depth + 1);
        };
        auto& Roots = J["scenes"][(size_t)J["scene"].Int(0)]["nodes"]; if (Roots.Items.empty()) for (size_t I = 0; I < J["nodes"].Items.size(); ++I) Walk(Walk, (int)I, {}, 0); else for (auto& R : Roots.Items) Walk(Walk, R.Int(), {}, 0);
        Levels.push_back(std::move(L)); return true;
    }
};

} // namespace Frozen
