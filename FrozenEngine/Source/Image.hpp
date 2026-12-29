#pragma once
#include <algorithm>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <functional>
#include <vector>

namespace Frozen {

struct Image { // Картинка RGBA, 4 байта на точку
    int Width = 0, Height = 0; std::vector<uint8_t> Data; bool Clear = false; // Clear - есть прозрачные точки
    static inline std::function<bool(const uint8_t*, size_t, Image&)> Decoder; // Чужой декодер для форматов, которых движок не знает (JPEG, WebP): в Android это BitmapFactory
    bool Empty() const { return Data.empty(); }
    static bool Load(const uint8_t* In, size_t Size, Image& Out) { return (LoadPng(In, Size, Out) || (Decoder && Decoder(In, Size, Out))) && Out.Check(); }
    bool Check() { // Размеры сходятся и есть ли прозрачность
        if (Width <= 0 || Height <= 0 || Data.size() != size_t(Width) * Height * 4) { *this = {}; return false; }
        Clear = false; for (size_t I = 3; I < Data.size(); I += 4) if (Data[I] < 250) { Clear = true; break; }
        return true;
    }
    Image Half() const { // Вдвое меньше: для мип-уровней
        Image H; H.Width = std::max(1, Width / 2), H.Height = std::max(1, Height / 2), H.Data.resize(size_t(H.Width) * H.Height * 4), H.Clear = Clear;
        for (int Y = 0; Y < H.Height; ++Y) for (int X = 0; X < H.Width; ++X) for (int C = 0; C < 4; ++C) {
            int X1 = std::min(X * 2 + 1, Width - 1), Y1 = std::min(Y * 2 + 1, Height - 1), S = 0; for (int A : {X * 2, X1}) for (int B : {Y * 2, Y1}) S += Data[(size_t(std::min(B, Height - 1)) * Width + std::min(A, Width - 1)) * 4 + C];
            H.Data[(size_t(Y) * H.Width + X) * 4 + C] = uint8_t((S + 2) / 4);
        }
        return H;
    }

    static bool Inflate(const uint8_t* In, size_t Size, std::vector<uint8_t>& Out, size_t Limit) { // Распаковка DEFLATE. Повреждённые данные - false
        size_t At = 0; uint32_t Hold = 0; int Have = 0;
        auto Need = [&](int N) { while (Have < N) { if (At >= Size + 4) return false; Hold |= uint32_t(At < Size ? In[At] : 0) << Have, ++At, Have += 8; } return true; };
        auto Take = [&](int N) { if (!Need(N)) return -1; int V = int(Hold & ((1u << N) - 1)); Hold >>= N, Have -= N; return V; };
        struct Tree { uint16_t Count[16], Symbol[320]; bool Build(const uint8_t* L, int N) { std::memset(Count, 0, sizeof(Count)); for (int I = 0; I < N; ++I) ++Count[L[I]]; Count[0] = 0; int Left = 1; for (int I = 1; I < 16; ++I) if ((Left = Left * 2 - Count[I]) < 0) return false; uint16_t Next[16] = {}; for (int I = 1; I < 15; ++I) Next[I + 1] = Next[I] + Count[I]; for (int I = 0; I < N; ++I) if (L[I]) Symbol[Next[L[I]]++] = (uint16_t)I; return true; } } Lit, Far;
        auto Read = [&](const Tree& T) { int Code = 0, First = 0, Index = 0; for (int L = 1; L < 16; ++L) { if (!Need(1)) return -1; Code |= Hold & 1, Hold >>= 1, --Have; int C = T.Count[L]; if (Code - C < First) return (int)T.Symbol[Index + Code - First]; Index += C, First = (First + C) << 1, Code <<= 1; } return -1; };
        for (int Last = 0; !Last;) {
            Last = Take(1); int Kind = Take(2); uint8_t L[320] = {};
            if (Kind == 0) { Hold = 0, Have = 0; if (At + 4 > Size) return false; int N = In[At] | In[At + 1] << 8; At += 4; if (At + N > Size || Out.size() + N > Limit) return false; Out.insert(Out.end(), In + At, In + At + N), At += N; continue; }
            if (Kind == 1) { for (int I = 0; I < 288; ++I) L[I] = I < 144 ? 8 : I < 256 ? 9 : I < 280 ? 7 : 8; Lit.Build(L, 288); std::fill_n(L, 30, uint8_t(5)); Far.Build(L, 30); }
            else if (Kind == 2) {
                int Nl = Take(5) + 257, Nd = Take(5) + 1, Nc = Take(4) + 4; static const uint8_t Order[19] = {16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15}; if (Nl > 286 || Nd > 30) return false;
                for (int I = 0; I < Nc; ++I) { int V = Take(3); if (V < 0) return false; L[Order[I]] = (uint8_t)V; }
                Tree Len; if (!Len.Build(L, 19)) return false;
                std::memset(L, 0, sizeof(L)); for (int I = 0; I < Nl + Nd;) { int S = Read(Len); if (S < 0) return false; if (S < 16) { L[I++] = (uint8_t)S; continue; } int V = S == 16 ? (I ? L[I - 1] : -1) : 0, N = S == 16 ? 3 + Take(2) : S == 17 ? 3 + Take(3) : 11 + Take(7); if (V < 0 || I + N > Nl + Nd) return false; while (N--) L[I++] = (uint8_t)V; }
                if (!Lit.Build(L, Nl) || !Far.Build(L + Nl, Nd)) return false;
            } else return false;
            static const uint16_t Lb[29] = {3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258}, Db[30] = {1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577};
            static const uint8_t Le[29] = {0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0}, De[30] = {0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13};
            for (;;) {
                int S = Read(Lit); if (S < 0 || Out.size() >= Limit + 300) return false;
                if (S < 256) { Out.push_back((uint8_t)S); continue; } if (S == 256) break;
                if ((S -= 257) >= 29) return false; int N = Lb[S] + Take(Le[S]), D = Read(Far); if (D < 0 || D >= 30) return false;
                size_t Back = size_t(Db[D]) + Take(De[D]); if (Back > Out.size() || Out.size() + N > Limit + 300) return false;
                for (size_t From = Out.size() - Back; N--; ++From) Out.push_back(uint8_t(Out[From]));
            }
        }
        return true;
    }
    static bool LoadPng(const uint8_t* In, size_t Size, Image& Out) {
        static const uint8_t Sign[8] = {137, 80, 78, 71, 13, 10, 26, 10}; if (Size < 33 || std::memcmp(In, Sign, 8)) return false;
        auto U32 = [&](size_t I) { return uint32_t(In[I]) << 24 | In[I + 1] << 16 | In[I + 2] << 8 | In[I + 3]; };
        int W = 0, H = 0, Bits = 0, Type = 0, Lace = 0; std::vector<uint8_t> Pack, Raw; uint8_t Pal[256][4]; std::memset(Pal, 255, sizeof(Pal)); int Key[3] = {-1, -1, -1};
        for (size_t I = 8; I + 12 <= Size;) {
            size_t N = U32(I); const uint8_t* T = In + I + 4; size_t D = I + 8; if (N > Size || D + N + 4 > Size) return false;
            if (!std::memcmp(T, "IHDR", 4) && N >= 13) W = (int)U32(D), H = (int)U32(D + 4), Bits = In[D + 8], Type = In[D + 9], Lace = In[D + 12];
            else if (!std::memcmp(T, "PLTE", 4)) for (size_t K = 0; K < std::min<size_t>(N / 3, 256); ++K) std::memcpy(Pal[K], In + D + K * 3, 3);
            else if (!std::memcmp(T, "tRNS", 4)) { if (Type == 3) for (size_t K = 0; K < std::min<size_t>(N, 256); ++K) Pal[K][3] = In[D + K]; else for (size_t K = 0; K < 3 && K * 2 + 1 < N; ++K) Key[K] = In[D + K * 2] << 8 | In[D + K * 2 + 1]; }
            else if (!std::memcmp(T, "IDAT", 4)) Pack.insert(Pack.end(), In + D, In + D + N);
            else if (!std::memcmp(T, "IEND", 4)) break;
            I = D + N + 4;
        }
        const int Ch = Type == 0 ? 1 : Type == 2 ? 3 : Type == 3 ? 1 : Type == 4 ? 2 : Type == 6 ? 4 : 0;
        if (!Ch || W <= 0 || H <= 0 || W > 16384 || H > 16384 || size_t(W) * H > (1u << 26) || (Bits != 8 && Bits != 16 && !(Type != 2 && Type != 4 && Type != 6 && (Bits == 1 || Bits == 2 || Bits == 4))) || Pack.size() < 6) return false;
        size_t Px = Ch * Bits, Bpp = std::max<size_t>(1, Px / 8), Total = 0; static const int Sx[7] = {0, 4, 0, 2, 0, 1, 0}, Sy[7] = {0, 0, 4, 0, 2, 0, 1}, Dx[7] = {8, 8, 4, 4, 2, 2, 1}, Dy[7] = {8, 8, 8, 4, 4, 2, 2};
        auto Each = [&](auto&& Do) { if (!Lace) return Do(W, H, 0, 0, 1, 1); for (int P = 0; P < 7; ++P) if (int Pw = (W - Sx[P] + Dx[P] - 1) / Dx[P], Ph = (H - Sy[P] + Dy[P] - 1) / Dy[P]; Pw > 0 && Ph > 0 && !Do(Pw, Ph, Sx[P], Sy[P], Dx[P], Dy[P])) return false; return true; };
        Each([&](int Pw, int Ph, int, int, int, int) { Total += (1 + (Pw * Px + 7) / 8) * Ph; return true; });
        if (!Inflate(Pack.data() + 2, Pack.size() - 2, Raw, Total) || Raw.size() < Total) return false;
        Out.Width = W, Out.Height = H, Out.Data.assign(size_t(W) * H * 4, 255); size_t At = 0;
        return Each([&](int Pw, int Ph, int X0, int Y0, int Xs, int Ys) {
            size_t Line = (Pw * Px + 7) / 8; std::vector<uint8_t> Zero(Line); uint8_t* Prev = Zero.data();
            for (int Y = 0; Y < Ph; ++Y) {
                int F = Raw[At++]; uint8_t* L = &Raw[At]; At += Line; if (F > 4) return false;
                for (size_t I = 0; I < Line; ++I) { int A = I >= Bpp ? L[I - Bpp] : 0, B = Prev[I], C = I >= Bpp ? Prev[I - Bpp] : 0, P = 0; if (F == 1) P = A; else if (F == 2) P = B; else if (F == 3) P = (A + B) / 2; else if (F == 4) { int Q = A + B - C, Pa = std::abs(Q - A), Pb = std::abs(Q - B), Pc = std::abs(Q - C); P = Pa <= Pb && Pa <= Pc ? A : Pb <= Pc ? B : C; } L[I] = uint8_t(L[I] + P); }
                Prev = L;
                for (int X = 0; X < Pw; ++X) {
                    uint8_t* D = &Out.Data[(size_t(Y0 + Y * Ys) * W + X0 + X * Xs) * 4]; auto Get = [&](int C) { size_t I = X * Ch + C; return Bits == 16 ? L[I * 2] << 8 | L[I * 2 + 1] : Bits == 8 ? L[I] : L[I * Bits / 8] >> (8 - Bits - I * Bits % 8) & ((1 << Bits) - 1); }; auto To8 = [&](int V) { return uint8_t(Bits == 16 ? V >> 8 : Bits == 8 ? V : V * 255 / ((1 << Bits) - 1)); };
                    if (Type == 3) { std::memcpy(D, Pal[Get(0)], 4); continue; }
                    int V[4] = {Get(0), Ch > 2 ? Get(1) : 0, Ch > 2 ? Get(2) : 0, 0}; if (Ch < 3) D[0] = D[1] = D[2] = To8(V[0]); else for (int C = 0; C < 3; ++C) D[C] = To8(V[C]);
                    D[3] = Ch == 2 ? To8(Get(1)) : Ch == 4 ? To8(Get(3)) : Key[0] >= 0 && V[0] == Key[0] && (Ch == 1 || (V[1] == Key[1] && V[2] == Key[2])) ? 0 : 255;
                }
            }
            return true;
        });
    }
    std::vector<uint8_t> ToPng() const { // Без сжатия: для снимков экрана
        std::vector<uint8_t> Out{137, 80, 78, 71, 13, 10, 26, 10}, Raw{0x78, 1}; auto Crc = [](const uint8_t* D, size_t N) { uint32_t C = ~0u; while (N--) { C ^= *D++; for (int K = 0; K < 8; ++K) C = C >> 1 ^ (C & 1 ? 0xEDB88320u : 0); } return ~C; };
        auto U32 = [&](std::vector<uint8_t>& V, uint32_t X) { for (int S = 24; S >= 0; S -= 8) V.push_back(uint8_t(X >> S)); };
        auto Chunk = [&](const char* T, const std::vector<uint8_t>& D) { U32(Out, (uint32_t)D.size()); size_t At = Out.size(); Out.insert(Out.end(), T, T + 4), Out.insert(Out.end(), D.begin(), D.end()), U32(Out, Crc(&Out[At], D.size() + 4)); };
        std::vector<uint8_t> Head; U32(Head, Width), U32(Head, Height), Head.insert(Head.end(), {8, 6, 0, 0, 0}), Chunk("IHDR", Head);
        std::vector<uint8_t> Lines; for (int Y = 0; Y < Height; ++Y) Lines.push_back(0), Lines.insert(Lines.end(), &Data[size_t(Y) * Width * 4], &Data[size_t(Y) * Width * 4] + Width * 4);
        uint32_t A = 1, B = 0; for (uint8_t V : Lines) A = (A + V) % 65521, B = (B + A) % 65521;
        for (size_t I = 0; I < Lines.size(); I += 65535) { size_t N = std::min<size_t>(65535, Lines.size() - I); Raw.push_back(I + N == Lines.size()), Raw.push_back(uint8_t(N)), Raw.push_back(uint8_t(N >> 8)), Raw.push_back(uint8_t(~N)), Raw.push_back(uint8_t(~N >> 8)), Raw.insert(Raw.end(), Lines.begin() + I, Lines.begin() + I + N); }
        U32(Raw, B << 16 | A), Chunk("IDAT", Raw), Chunk("IEND", {}); return Out;
    }
};

} // namespace Frozen
