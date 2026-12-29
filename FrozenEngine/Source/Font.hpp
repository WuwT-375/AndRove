#pragma once
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <memory>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

namespace Frozen {

class Typeface { // Файл TrueType: контуры букв и их ширины
public:
    float Ascent = .8f, Descent = -.2f; // В долях размера шрифта
    static std::shared_ptr<Typeface> Load(std::vector<uint8_t> Data) {
        auto F = std::make_shared<Typeface>(); F->D = std::move(Data); size_t Base = 0; if (F->D.size() < 32) return nullptr;
        if (!std::memcmp(F->D.data(), "ttcf", 4)) Base = F->U32(12);
        auto Table = [&](const char* Name) -> size_t { int N = F->U16(Base + 4); for (int I = 0; I < N; ++I) if (size_t E = Base + 12 + I * 16; E + 16 <= F->D.size() && !std::memcmp(&F->D[E], Name, 4)) return F->U32(E + 8); return 0; };
        size_t Head = Table("head"), Hhea = Table("hhea"), Maxp = Table("maxp"), Cmap = Table("cmap"); F->Loca = Table("loca"), F->Glyf = Table("glyf"), F->Hmtx = Table("hmtx");
        if (!Head || !Hhea || !Maxp || !Cmap || !F->Loca || !F->Glyf || !F->Hmtx) return nullptr;
        F->Em = std::max(F->U16(Head + 18), 16), F->Long = F->U16(Head + 50), F->Count = F->U16(Maxp + 4), F->Wide = std::max(F->U16(Hhea + 34), 1), F->Ascent = F->S16(Hhea + 4) / (float)F->Em, F->Descent = F->S16(Hhea + 6) / (float)F->Em;
        int Best = 0; for (int I = 0, N = F->U16(Cmap + 2); I < N; ++I) { size_t E = Cmap + 4 + I * 8; int P = F->U16(E), S = F->U16(E + 2); size_t At = Cmap + F->U32(E + 4); int Form = F->U16(At), Score = Form == 12 && (P == 0 || (P == 3 && S == 10)) ? 3 : Form == 4 && (P == 0 || (P == 3 && S == 1)) ? 2 : 0; if (Score > Best) Best = Score, F->Map = At; }
        return Best ? F : nullptr;
    }
    int Glyph(uint32_t C) const { // Номер контура буквы, 0 - такой нет
        if (U16(Map) == 12) { uint32_t Low = 0, High = U32(Map + 12); while (Low < High) { uint32_t M = (Low + High) / 2; size_t E = Map + 16 + size_t(M) * 12; if (C < U32(E)) High = M; else if (C > U32(E + 4)) Low = M + 1; else return int(U32(E + 8) + C - U32(E)); } return 0; }
        if (C > 0xFFFF) return 0;
        int N = U16(Map + 6) / 2, Low = 0, High = N; while (Low < High) { int M = (Low + High) / 2; if (U16(Map + 14 + M * 2) < (int)C) Low = M + 1; else High = M; }
        if (Low >= N) return 0; size_t End = Map + 14, Start = End + N * 2 + 2, Delta = Start + N * 2, Range = Delta + N * 2; int S = U16(Start + Low * 2), R = U16(Range + Low * 2); if ((int)C < S) return 0;
        int G = R ? U16(Range + Low * 2 + R + (C - S) * 2) : (int)C; return G ? (G + U16(Delta + Low * 2)) & 0xFFFF : 0;
    }
    float Advance(int G) const { return U16(Hmtx + std::min(G, Wide - 1) * 4) / (float)Em; }
    // Нарисовать букву: покрытие 0..255. X0, Y0 - левый верхний угол относительно точки на базовой линии
    std::vector<uint8_t> Draw(int G, float Size, int& W, int& H, int& X0, int& Y0) const {
        std::vector<Line> L; Outline(G, {Size / Em, 0, 0, Size / Em, 0, 0}, L, 0); W = H = X0 = Y0 = 0; if (L.empty()) return {};
        float Lx = 1e9f, Ly = 1e9f, Hx = -1e9f, Hy = -1e9f; for (auto& S : L) Lx = std::min({Lx, S.X0, S.X1}), Hx = std::max({Hx, S.X0, S.X1}), Ly = std::min({Ly, -S.Y0, -S.Y1}), Hy = std::max({Hy, -S.Y0, -S.Y1});
        X0 = (int)std::floor(Lx), Y0 = (int)std::floor(Ly), W = std::clamp((int)std::ceil(Hx) - X0 + 1, 1, 512), H = std::clamp((int)std::ceil(Hy) - Y0 + 1, 1, 512);
        std::vector<float> A(size_t(W) * H + W + 4); // Каждый отрезок добавляет площадь справа от себя, потом суммируем вдоль строк
        for (auto& S : L) {
            float Xa = S.X0 - X0, Ya = -S.Y0 - Y0, Xb = S.X1 - X0, Yb = -S.Y1 - Y0; if (Ya == Yb) continue;
            float Dir = 1; if (Ya > Yb) std::swap(Xa, Xb), std::swap(Ya, Yb), Dir = -1;
            float Dx = (Xb - Xa) / (Yb - Ya), X = Xa; if (Ya < 0) X -= Ya * Dx;
            for (int Y = std::max(0, (int)Ya); Y < std::min(H, (int)std::ceil(Yb)); ++Y) {
                float* R = &A[size_t(Y) * W]; float Dy = std::min(Y + 1.f, Yb) - std::max((float)Y, Ya), Next = X + Dx * Dy, D = Dy * Dir, Left = std::clamp(std::min(X, Next), 0.f, W - 1.f), Right = std::clamp(std::max(X, Next), 0.f, W - 1.f), Lf = std::floor(Left); int Li = (int)Lf, Ri = (int)std::ceil(Right);
                if (Ri <= Li + 1) { float M = .5f * (Left + Right) - Lf; R[Li] += D - D * M, R[Li + 1] += D * M; }
                else { float S1 = 1 / (Right - Left), Xf = Left - Lf, A0 = .5f * S1 * (1 - Xf) * (1 - Xf), Xt = Right - Ri + 1, Am = .5f * S1 * Xt * Xt; R[Li] += D * A0; if (Ri == Li + 2) R[Li + 1] += D * (1 - A0 - Am); else { float A1 = S1 * (1.5f - Xf); R[Li + 1] += D * (A1 - A0); for (int I = Li + 2; I < Ri - 1; ++I) R[I] += D * S1; float A2 = A1 + (Ri - Li - 3) * S1; R[Ri - 1] += D * (1 - A2 - Am); } R[Ri] += D * Am; }
                X = Next;
            }
        }
        std::vector<uint8_t> Out(size_t(W) * H); for (int Y = 0; Y < H; ++Y) { float Sum = 0; for (int X = 0; X < W; ++X) Sum += A[size_t(Y) * W + X], Out[size_t(Y) * W + X] = (uint8_t)std::min(255.f, std::fabs(Sum) * 255 + .5f); } return Out;
    }
    size_t Bytes() const { return D.size(); }
private:
    std::vector<uint8_t> D; size_t Loca = 0, Glyf = 0, Hmtx = 0, Map = 0; int Em = 1000, Long = 0, Count = 0, Wide = 1;
    struct Line { float X0, Y0, X1, Y1; }; struct Turn { float A, B, C, D, X, Y; };
    int U16(size_t I) const { return I + 2 <= D.size() ? D[I] << 8 | D[I + 1] : 0; } int S16(size_t I) const { return (int16_t)U16(I); } uint32_t U32(size_t I) const { return uint32_t(U16(I)) << 16 | (uint32_t)U16(I + 2); }
    void Outline(int G, Turn T, std::vector<Line>& Out, int Depth) const {
        if (G < 0 || G >= Count || Depth > 6 || Out.size() > 20000) return;
        size_t A = Long ? U32(Loca + G * 4) : size_t(U16(Loca + G * 2)) * 2, B = Long ? U32(Loca + G * 4 + 4) : size_t(U16(Loca + G * 2 + 2)) * 2; if (A >= B || Glyf + B > D.size()) return; size_t P = Glyf + A; int N = S16(P); P += 10;
        if (N < 0) { // Составная буква: например, Й из И и кратки
            for (int F = 32; F & 32;) { F = U16(P); int Id = U16(P + 2); P += 4; Turn M{1, 0, 0, 1, 0, 0}; if (F & 1) M.X = S16(P), M.Y = S16(P + 2), P += 4; else M.X = (int8_t)(U16(P) >> 8), M.Y = (int8_t)(U16(P) & 255), P += 2; if (!(F & 2)) M.X = M.Y = 0; auto Part = [&] { float V = S16(P) / 16384.f; P += 2; return V; }; if (F & 8) M.A = M.D = Part(); else if (F & 64) M.A = Part(), M.D = Part(); else if (F & 128) M.A = Part(), M.B = Part(), M.C = Part(), M.D = Part(); 
                Outline(Id, {T.A * M.A + T.C * M.B, T.B * M.A + T.D * M.B, T.A * M.C + T.C * M.D, T.B * M.C + T.D * M.D, T.A * M.X + T.C * M.Y + T.X, T.B * M.X + T.D * M.Y + T.Y}, Out, Depth + 1); if (P + 4 > D.size()) return; }
            return;
        }
        if (!N) return;
        std::vector<int> End(N); for (int I = 0; I < N; ++I) End[I] = U16(P + I * 2); int Total = End.back() + 1; P += N * 2; P += 2 + U16(P); if (Total > 10000) return;
        std::vector<uint8_t> Flag; while ((int)Flag.size() < Total) { if (P >= D.size()) return; uint8_t F = D[P++]; Flag.push_back(F); if (F & 8) { if (P >= D.size()) return; for (int R = D[P++]; R-- && (int)Flag.size() < Total;) Flag.push_back(F); } }
        struct Dot { float X, Y; bool On; }; std::vector<Dot> V(Total); int X = 0, Y = 0; for (int I = 0; I < Total; ++I) { int F = Flag[I]; if (F & 2) { if (P >= D.size()) return; int S = D[P++]; X += F & 16 ? S : -S; } else if (!(F & 16)) X += S16(P), P += 2; V[I].X = (float)X, V[I].On = F & 1; }
        for (int I = 0; I < Total; ++I) { int F = Flag[I]; if (F & 4) { if (P >= D.size()) return; int S = D[P++]; Y += F & 32 ? S : -S; } else if (!(F & 32)) Y += S16(P), P += 2; V[I].Y = (float)Y; }
        for (Dot& Q : V) { float Qx = T.A * Q.X + T.C * Q.Y + T.X, Qy = T.B * Q.X + T.D * Q.Y + T.Y; Q.X = Qx, Q.Y = Qy; }
        for (int I = 0, From = 0; I < N; From = End[I++] + 1) {
            int M = End[I] - From + 1; if (M < 2 || End[I] >= Total) continue; auto At = [&](int K) { return V[From + (K % M + M) % M]; }; auto Mid = [](Dot A, Dot B) { return Dot{(A.X + B.X) / 2, (A.Y + B.Y) / 2, true}; };
            int S = 0; while (S < M && !At(S).On) ++S; Dot Start = S < M ? At(S) : Mid(At(0), At(M - 1)), Now = Start; if (S == M) S = M - 1;
            for (int K = 1; K <= M; ++K) { Dot C = At(S + K); if (C.On) { Out.push_back({Now.X, Now.Y, C.X, C.Y}), Now = C; continue; } Dot Next = K == M ? Start : At(S + K + 1), To = K == M ? Start : Next.On ? Next : Mid(C, Next); // Квадратичная кривая - отрезками
                float Bend = std::fabs(Now.X - 2 * C.X + To.X) + std::fabs(Now.Y - 2 * C.Y + To.Y); int Steps = std::clamp((int)std::ceil(std::sqrt(Bend * 1.5f)), 1, 12); Dot Was = Now; for (int J = 1; J <= Steps; ++J) { float U = J / (float)Steps, W = 1 - U; Dot E{W * W * Now.X + 2 * W * U * C.X + U * U * To.X, W * W * Now.Y + 2 * W * U * C.Y + U * U * To.Y, true}; Out.push_back({Was.X, Was.Y, E.X, E.Y}), Was = E; } Now = To; if (K < M && Next.On) ++K; }
            if (Now.X != Start.X || Now.Y != Start.Y) Out.push_back({Now.X, Now.Y, Start.X, Start.Y});
        }
    }
};

class Letters { // Атлас: каждая буква каждого размера рисуется один раз и лежит в общей картинке
public:
    static constexpr int Side = 1024; std::vector<uint8_t> Pixels; uint32_t Version = 0; // Version растёт, когда в атласе что-то поменялось
    struct Letter { float Advance = 0; short X = 0, Y = 0, W = 0, H = 0, Dx = 0, Dy = 0; };
    std::vector<std::shared_ptr<Typeface>> Fonts; // Первый - основной, остальные выручают, если в нём нет буквы
    bool Add(std::vector<uint8_t> File) { if (auto F = Typeface::Load(std::move(File))) { Fonts.push_back(F), Known.clear(), Reset(); return true; } return false; }
    bool AddFile(const char* Path) { std::FILE* F = std::fopen(Path, "rb"); if (!F) return false; std::vector<uint8_t> D; uint8_t B[65536]; for (size_t N; (N = std::fread(B, 1, sizeof(B), F)) > 0;) D.insert(D.end(), B, B + N); std::fclose(F); return Add(std::move(D)); }
    void AddSystem() { // Шрифты, которые уже есть в системе
        if (!Fonts.empty()) return;
        for (const char* P : {"/system/fonts/Roboto-Regular.ttf", "/system/fonts/NotoSans-Regular.ttf", "/system/fonts/DroidSans.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/usr/share/fonts/TTF/DejaVuSans.ttf", "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf", "C:/Windows/Fonts/segoeui.ttf", "C:/Windows/Fonts/arial.ttf", "/System/Library/Fonts/Supplemental/Arial.ttf", "/Library/Fonts/Arial.ttf"}) if (AddFile(P)) break;
        for (const char* P : {"/system/fonts/DroidSansFallback.ttf", "/system/fonts/NotoSansArabic-Regular.ttf"}) AddFile(P);
    }
    void Free() { std::vector<uint8_t>().swap(Pixels), Known.clear(), ++Version, ++Epoch; } // Атлас появится снова, когда понадобится
    const Letter& Get(uint32_t Code, int Size) {
        if (Pixels.empty()) Reset();
        uint64_t Key = uint64_t(Code) << 16 | uint32_t(Size); if (auto It = Known.find(Key); It != Known.end()) return It->second;
        Letter L; int G = 0; const Typeface* F = nullptr; for (auto& T : Fonts) if ((G = T->Glyph(Code))) { F = T.get(); break; } if (!F && !Fonts.empty()) F = Fonts[0].get();
        if (F) {
            L.Advance = F->Advance(G) * Size; int W, H, X, Y; auto P = F->Draw(G, (float)Size, W, H, X, Y);
            if (W && H && W < Side - 2 && H < Side - 2) {
                if (Px + W + 1 > Side) Px = 1, Py += Row + 1, Row = 0;
                if (Py + H + 1 > Side) Reset(); // Место кончилось: начинаем атлас заново, нужные буквы вернутся сами
                for (int I = 0; I < H; ++I) std::memcpy(&Pixels[size_t(Py + I) * Side + Px], &P[size_t(I) * W], W);
                L.X = (short)Px, L.Y = (short)Py, L.W = (short)W, L.H = (short)H, L.Dx = (short)X, L.Dy = (short)Y, Px += W + 1, Row = std::max(Row, H), ++Version;
            }
        }
        return Known[Key] = L;
    }
    float Rise(int Size) const { return Fonts.empty() ? Size * .8f : Fonts[0]->Ascent * Size; } // Высота базовой линии от верха строки
    float Line(int Size) const { return Fonts.empty() ? (float)Size : (Fonts[0]->Ascent - Fonts[0]->Descent) * Size; }
    void Reset() { Pixels.assign(size_t(Side) * Side, 0), Known.clear(), Px = 4, Py = 0, Row = 4, ++Version, ++Epoch; for (int Y = 0; Y < 3; ++Y) for (int X = 0; X < 3; ++X) Pixels[Y * Side + X] = 255; } // В углу - белый квадрат для сплошной заливки
    uint32_t Epoch = 0; // Растёт при сбросе: старые места букв больше не верны
    static uint32_t Next(std::string_view S, size_t& I) { // Символ UTF-8
        uint8_t C = (uint8_t)S[I++]; int N = C < 0x80 ? 0 : C >> 5 == 6 ? 1 : C >> 4 == 14 ? 2 : C >> 3 == 30 ? 3 : -1; if (!N) return C; if (N < 0) return 0xFFFD;
        uint32_t V = C & (0x3F >> N); while (N--) { if (I >= S.size() || ((uint8_t)S[I] & 0xC0) != 0x80) return 0xFFFD; V = V << 6 | ((uint8_t)S[I++] & 0x3F); } return V;
    }
    struct Row1 { size_t From, To; float Width; };
    std::vector<Row1> Break(std::string_view S, int Size, float Width) { // Разбить на строки. Width <= 0 - только по переводам строк
        std::vector<Row1> Out; size_t From = 0, Space = 0; float W = 0, AtSpace = 0; bool Has = false;
        for (size_t I = 0; I <= S.size();) {
            size_t Was = I; uint32_t C = I < S.size() ? Next(S, I) : '\n'; if (Was == S.size()) ++I;
            if (C == '\n') { Out.push_back({From, Was, W}), From = I, W = 0, Has = false; continue; }
            float A = Get(C, Size).Advance;
            if (Width > 0 && W + A > Width && Was > From) { if (Has) Out.push_back({From, Space, AtSpace}), W -= AtSpace + Get(' ', Size).Advance, From = Space + 1; else Out.push_back({From, Was, W}), W = 0, From = Was; Has = false; }
            if (C == ' ') Space = Was, AtSpace = W, Has = true;
            W += A;
        }
        return Out;
    }
private:
    std::unordered_map<uint64_t, Letter> Known; int Px = 4, Py = 0, Row = 4;
};

} // namespace Frozen
