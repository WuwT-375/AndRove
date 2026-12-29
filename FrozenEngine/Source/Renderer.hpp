#pragma once
#include "Blinds.hpp"
#include "Gui.hpp"
#include "Patterns.hpp"
#include "Shaders.hpp"
#include <GLES3/gl3.h>
#include <array>
#include <set>

namespace Frozen {

// Отрисовка через OpenGL ES 3.0. Стоящие части лежат в видеопамяти страницами по 128 штук и не трогаются, движущиеся переписываются каждый кадр, большие сборки двигаются одной матрицей
class Renderer {
public:
    float Scale = 1;            // Доля разрешения для мира: 0.5 - вдвое меньше по каждой стороне. Интерфейс всегда в полном
    float Budget = 0;           // Сколько миллисекунд отводится на кадр: Scale сам подстраивается. 0 - не трогать
    float Far = 3000;           // Дальше этого ничего не рисуется
    float Small = .7f;          // Части мельче стольких точек экрана пропускаются
    bool Shadows = true; int ShadowSide = 1024; float ShadowNear = 48, ShadowFar = 260; // Две карты теней: ближняя и дальняя
    bool Occlude = true, Reuse = true; // Отсекать закрытое. Не рисовать кадр, если ничего не изменилось
    struct { int Draws = 0, Triangles = 0, Parts = 0, Pages = 0, Shown = 0, Hidden = 0, Patches = 0, Moving = 0, ShadowDraws = 0; float Prepare = 0, Total = 0; size_t Video = 0; bool Drawn = false; } Stats;

    void Reset() { Dead = true; } // Контекст потерян (Android так делает при сворачивании): всё создастся заново
    bool Alive() const { return !Dead; }
    void Release(Game& G) { // Вернуть всю видеопамять. Вызывать из потока с тем же контекстом OpenGL
        std::vector<uint32_t>& Old = G.Ground.Retired;
        if (!Dead) {
            glUseProgram(0), glBindVertexArray(0); // Занятую программу OpenGL удалил бы только потом
            for (size_t I = 0; I + 2 < Old.size(); I += 3) glDeleteVertexArrays(1, &Old[I]), glDeleteBuffers(2, &Old[I + 1]);
            for (Program* P : {&PartP, &SkinP, &CutP, &DecalP, &PartShadeP, &LandP, &LandShadeP, &WetP, &SkyP, &GuiP, &CopyP}) glDeleteProgram(P->Id);
            for (auto& S : Shells) if (S.Vao) glDeleteVertexArrays(1, &S.Vao), glDeleteBuffers(1, &S.Vbo), glDeleteBuffers(1, &S.Ibo);
            for (auto& P : G.Assets.Pictures) if (P->Gpu) glDeleteTextures(1, &P->Gpu);
            const GLuint Arrays[] = {ShapeVao, EmptyVao, GuiVao}, Buffers[] = {ShapeVbo, ShapeIbo, PageBuf, FlowBuf, FrameBuf, KindBuf, GuiBuf}, Textures[] = {PatternTex, ShadowTex, LampTex, LetterTex, WhiteTex, SceneTex}, Frames[] = {ShadowFbo, SceneFbo};
            glDeleteVertexArrays(3, Arrays), glDeleteBuffers(7, Buffers), glDeleteTextures(6, Textures), glDeleteFramebuffers(2, Frames), glDeleteRenderbuffers(1, &SceneDepth);
        }
        for (auto& P : G.Assets.Pictures) P->Gpu = P->Sent = 0;
        Old.clear(), Stats = {}, *this = Renderer(*this, 0); std::vector<Page>().swap(Book), std::vector<Spot>().swap(Where), std::vector<Item>().swap(Flow), std::vector<int>().swap(Free), std::vector<uint32_t>().swap(Bits); // Присваивание оставило бы память занятой
    }
    bool Draw(Game& G, Interface& U, int Width, int Height, float Elapsed = 1 / 60.f, GLuint Target = 0) { // false - кадр такой же, как прошлый, показывать нечего
        auto Clock0 = std::chrono::steady_clock::now(); if (Width <= 0 || Height <= 0) return false;
        if (Dead) Create(G);
        Time += Elapsed, Tune(Elapsed); World& W = G.Physics; const Frame Eye = G.View->Place; const float Focal = 1 / std::tan(std::clamp(G.View->Fov, 10.f, 120.f) * .00872665f), Aspect = Width / (float)Height; Lens = Focal * Height * .5f * Scale;
        G.Ground.Update(W.Ground, Eye.Position, std::min(Far, G.Light->FogEnd * 1.2f), G.Ground.Stats.Waiting > 40 || !Beat ? 10.f : 2.f); // Пока мир загружается, на рельеф отводим больше времени
        U.Update(G, (float)Width, (float)Height); Refresh(G);
        Sign S{W.Version, G.GuiVersion, G.SkinVersion, U.Version, W.Ground.Version, (uint32_t)G.Ground.Stats.Waiting, Width, Height, Eye, G.View->Fov, G.Light->Hour, G.Light->Brightness, G.Light->FogEnd, G.Light->Ambient, G.Light->Fog, G.Light->Top, Lamps(G), Scale}; const bool Wet = Seas > 0;
        if (Reuse && S == Last && !Wet && !G.Ground.Stats.Built && !Fresh) { Stats.Drawn = false; return false; } Last = S, Fresh = false;
        Stats = {}, Stats.Drawn = true, Stats.Video = Video(); Mat4 View = Mat4::View(Eye), Lensed = Mat4::Perspective(Focal, Aspect, .5f, std::max(Far, 100.f) * 1.5f) * View; Funnel See(Lensed); const Mat3 Axes = Eye.Rotation.ToMatrix(); Vec3 Sun = G.Light->Sun();
        // ---------- Что видно ----------
        Cover(G, Lensed, See, Eye.Position); std::vector<Shot> Seen; Collect(W, See, Eye.Position, Lens, Seen, true); Flow.clear(), Runs.clear(); Moving(G, See, Eye.Position); std::vector<Patch*> Land; for (Patch* P : G.Ground.Shown) if (See.Sees(P->Low, P->High) && !(Occlude && Curtain.Hides(P->Low, P->High))) Land.push_back(P); std::sort(Land.begin(), Land.end(), [&](auto* A, auto* B) { return Away(A->Low, A->High, Eye.Position) < Away(B->Low, B->High, Eye.Position); });
        Decals(G, See, Eye.Position); const int Pw = std::max(1, int(Width * Scale + .5f)), Ph = std::max(1, int(Height * Scale + .5f)); Uniforms(G, Lensed, Eye, Axes, Sun, Pw, Ph); Light(G, View, See, Focal, Aspect);
        glDisable(GL_SCISSOR_TEST), glDisable(GL_STENCIL_TEST), glDepthMask(GL_TRUE), glColorMask(1, 1, 1, 1), glEnable(GL_CULL_FACE), glCullFace(GL_BACK), glFrontFace(GL_CCW); Upload(FlowBuf, Flow);
        if (Shadows && G.Light->Shadows) Shade(G, Eye.Position, Axes.C * -1, Sun);
        glBindBuffer(GL_UNIFORM_BUFFER, FrameBuf), glBufferData(GL_UNIFORM_BUFFER, sizeof(Frame0), &Now, GL_STREAM_DRAW), glBindBufferBase(GL_UNIFORM_BUFFER, 0, FrameBuf), glBindBufferBase(GL_UNIFORM_BUFFER, 1, KindBuf);
        Stats.Prepare = std::chrono::duration<float, std::milli>(std::chrono::steady_clock::now() - Clock0).count();
        // ---------- Мир ----------
        const bool Direct = Scale > .995f; if (!Direct) Canvas(Pw, Ph); glBindFramebuffer(GL_FRAMEBUFFER, Direct ? Target : SceneFbo), glViewport(0, 0, Pw, Ph), glEnable(GL_DEPTH_TEST), glDepthFunc(GL_LEQUAL), glDisable(GL_BLEND), glClear(GL_DEPTH_BUFFER_BIT);
        glActiveTexture(GL_TEXTURE0), glBindTexture(GL_TEXTURE_2D_ARRAY, PatternTex), glActiveTexture(GL_TEXTURE1), glBindTexture(GL_TEXTURE_2D, ShadowTex), glActiveTexture(GL_TEXTURE2), glBindTexture(GL_TEXTURE_2D, LampTex), glActiveTexture(GL_TEXTURE3);
        Use(PartP), Root(PartP, {}); glBindVertexArray(ShapeVao); Pages(W, Seen, PartP, false); Runs3(PartP, false); Models(G, false);
        Use(LandP), Ground(Land, LandP, false);
        Use(SkyP), glUniform4f(At(SkyP, "Right"), Axes.A.X * Aspect / Focal, Axes.A.Y * Aspect / Focal, Axes.A.Z * Aspect / Focal, 0), glUniform4f(At(SkyP, "Up"), Axes.B.X / Focal, Axes.B.Y / Focal, Axes.B.Z / Focal, 0), glBindVertexArray(EmptyVao), glDrawArrays(GL_TRIANGLE_STRIP, 0, 3), ++Stats.Draws;
        glEnable(GL_BLEND), glBlendFunc(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA), glDepthMask(GL_FALSE); glDisable(GL_CULL_FACE), Stickers(G), glEnable(GL_CULL_FACE); Sea(Land); Use(PartP), glBindVertexArray(ShapeVao); Root(PartP, {}); Runs3(PartP, true); Models(G, true); glDisable(GL_CULL_FACE), Signs(G, U, Lensed, Eye, Axes, Width, Height, false); glDepthMask(GL_TRUE);
        if (!Direct) { const GLenum Drop = GL_DEPTH_ATTACHMENT; glInvalidateFramebuffer(GL_FRAMEBUFFER, 1, &Drop), glBindFramebuffer(GL_FRAMEBUFFER, Target), glViewport(0, 0, Width, Height), glDisable(GL_DEPTH_TEST), glDisable(GL_BLEND), Use(CopyP), glBindTexture(GL_TEXTURE_2D, SceneTex), glUniform4f(At(CopyP, "Mode"), 1.f / Pw, 1.f / Ph, .12f, 0), glBindVertexArray(EmptyVao), glDrawArrays(GL_TRIANGLE_STRIP, 0, 3); }
        // ---------- Интерфейс ----------
        glViewport(0, 0, Width, Height), glDisable(GL_DEPTH_TEST), glDisable(GL_CULL_FACE), glEnable(GL_BLEND); Signs(G, U, Lensed, Eye, Axes, Width, Height, true); Flat(G, U, Width, Height); glBindVertexArray(0), glDisable(GL_BLEND);
        Stats.Total = std::chrono::duration<float, std::milli>(std::chrono::steady_clock::now() - Clock0).count(); return true;
    }
    static Image Capture(int Width, int Height) { Image I; I.Width = Width, I.Height = Height, I.Data.resize(size_t(Width) * Height * 4); glPixelStorei(GL_PACK_ALIGNMENT, 1), glReadPixels(0, 0, Width, Height, GL_RGBA, GL_UNSIGNED_BYTE, I.Data.data()); for (int Y = 0; Y < Height / 2; ++Y) std::swap_ranges(&I.Data[size_t(Y) * Width * 4], &I.Data[size_t(Y) * Width * 4] + Width * 4, &I.Data[size_t(Height - 1 - Y) * Width * 4]); for (size_t P = 3; P < I.Data.size(); P += 4) I.Data[P] = 255; return I; }
    size_t Video() const { if (Dead) return 0; size_t S = (PageRoom * PageSize + Flow.capacity()) * sizeof(Item) + size_t(ShadowSide) * ShadowSide * 4 + size_t(PatternSide) * PatternSide * 4 * Patterns::Count * 4 / 3 + LandBytes + PictureBytes + ModelBytes + size_t(SceneW) * SceneH * 8 + size_t(Letters::Side) * Letters::Side; return S; } // Примерный расход видеопамяти
    size_t Bytes() const { return Book.capacity() * sizeof(Page) + Where.capacity() * 8 + Flow.capacity() * sizeof(Item) + Free.capacity() * 4; }

private:
    struct Item { float X, Y, Z; int16_t Q[4]; uint16_t S[3]; uint8_t Kind, Side; uint32_t Tint; }; static_assert(sizeof(Item) == 32); // Одна часть для видеокарты
    static constexpr int PageSize = 136, Fill = 128; // 128 частей и до 8 укрупнённых коробок, которые заменяют их вдали
    struct Page { uint64_t Key = 0; int Kind = 0, Host = -1, Count = 0, Coarse = 0, Next = -1; Vec3 Low, High; bool Dirty = false, Used = false; float Size[Fill]; int Ids[Fill]; }; // Host - корень большой сборки: места частей тогда в его осях
    struct Shot { int Page, Count; bool Coarse; float Away; }; struct Run { int Shape, From, Count; bool Clear; int Model = 0, Level = 0, Skin = 0; };
    struct Frame0 { Mat4 View, Shade0, Shade1; float Eye[4], Front[4], SunWay[4], SunTint[4], SkyTint[4], EarthTint[4], FogTint[4], FogAt[4], Screen[4], Extra[4], Water[4], SkyTop[4], LampAt[64][4], LampTint[64][4], LampWay[64][4]; } Now;
    struct Sign { uint32_t A, B, C, D, E, F; int W, H; Frame Eye; float Fov, Hour, Bright, Fog; Color Sky, Haze, Top; uint32_t Lamp; float Scale; bool operator==(const Sign&) const = default; } Last{};
    struct Program { GLuint Id = 0; std::vector<std::pair<const char*, GLint>> Known; }; Program PartP, SkinP, CutP, DecalP, PartShadeP, LandP, LandShadeP, WetP, SkyP, GuiP, CopyP;
    struct Form { int From, Count; } Forms[(int)Shape::Count][3] = {}; // Индексы каждой формы на трёх уровнях подробности
    struct Shell { GLuint Vao = 0, Vbo = 0, Ibo = 0; uint32_t Version = 0; std::vector<int> Start; };
    bool Dead = true, Fresh = true; float Time = 0, Lens = 500, Slow = 0; int SceneW = 0, SceneH = 0, PatternSide = 256, ShadowMade = 0; uint32_t Epoch = ~0u, LetterVersion = ~0u, GuiSent = ~0u, Beat = 0; int Seas = 0; size_t LandBytes = 0, PictureBytes = 0, ModelBytes = 0, PageRoom = 0; Mat4 ShadeM[2], ShadeUsed[2]; uint32_t ShadeAt[2] = {~0u, ~0u};
    GLuint ShapeVao = 0, ShapeVbo = 0, ShapeIbo = 0, PageBuf = 0, FlowBuf = 0, FrameBuf = 0, KindBuf = 0, EmptyVao = 0, GuiVao = 0, GuiBuf = 0, PatternTex = 0, ShadowTex = 0, ShadowFbo = 0, LampTex = 0, LetterTex = 0, WhiteTex = 0, SceneFbo = 0, SceneTex = 0, SceneDepth = 0; std::unordered_map<Patch*, GLuint> LandVao; std::vector<Shell> Shells;
    std::vector<Page> Book; std::vector<int> Free; std::unordered_map<uint64_t, int> Shelf; std::unordered_map<int, std::vector<int>> Crowds; // Shelf - первая страница ячейки, Crowds - страницы больших сборок
    struct Spot { int Page = -1, At = -1; }; std::vector<Spot> Where; std::set<int> Glassy, Meshy, Walls; std::vector<Item> Flow; std::vector<Run> Runs; std::vector<uint32_t> Bits; Blinds Curtain;

    // ---------- Мелочи ----------
    static uint16_t Half(float V) { union { float F; uint32_t U; } X{V}; int E = int(X.U >> 23 & 255) - 112; uint32_t S = X.U >> 16 & 0x8000, M = X.U >> 13 & 1023; return uint16_t(E <= 0 ? S : E > 30 ? S | 0x7BFF : S | uint32_t(E) << 10 | M); }
    static uint32_t Tint(Vec3 C, float A) { auto B = [](float V) { return uint32_t(std::clamp(V, 0.f, 1.f) * 255 + .5f); }; return B(C.X) | B(C.Y) << 8 | B(C.Z) << 16 | B(A) << 24; }
    static Item Make(Vec3 P, Quat Q, Vec3 S, Vec3 C, float A, int Kind, int Side = 0) { auto T = [](float V) { return int16_t(V * 32767); }; return {P.X, P.Y, P.Z, {T(Q.X), T(Q.Y), T(Q.Z), T(Q.W)}, {Half(S.X), Half(S.Y), Half(S.Z)}, (uint8_t)Kind, (uint8_t)Side, Tint(C, A)}; }
    static float Away(Vec3 Low, Vec3 High, Vec3 E) { Vec3 D = Max(Max(Low - E, E - High), {}); return Length(D); }
    static GLint At(Program& P, const char* N) { for (auto& [K, V] : P.Known) if (K == N) return V; P.Known.push_back({N, glGetUniformLocation(P.Id, N)}); return P.Known.back().second; }
    static void Use(Program& P) { glUseProgram(P.Id); }
    static void Root(Program& P, const Frame& F) { glUniform4f(At(P, "RootAt"), F.Position.X, F.Position.Y, F.Position.Z, 0), glUniform4f(At(P, "RootTurn"), F.Rotation.X, F.Rotation.Y, F.Rotation.Z, F.Rotation.W); }
    template <class T> static void Upload(GLuint B, const std::vector<T>& D) { glBindBuffer(GL_ARRAY_BUFFER, B), glBufferData(GL_ARRAY_BUFFER, GLsizeiptr(std::max<size_t>(D.size(), 1) * sizeof(T)), nullptr, GL_STREAM_DRAW); if (!D.empty()) glBufferSubData(GL_ARRAY_BUFFER, 0, GLsizeiptr(D.size() * sizeof(T)), D.data()); }
    static void Items(GLuint B, size_t From) { glBindBuffer(GL_ARRAY_BUFFER, B), glVertexAttribIPointer(2, 4, GL_UNSIGNED_INT, 32, (void*)(From * 32)), glVertexAttribIPointer(3, 4, GL_UNSIGNED_INT, 32, (void*)(From * 32 + 16)); }
    void Tune(float Elapsed) { if (Budget <= 0 || Elapsed > .5f) return; Slow += (Elapsed * 1000 - Slow) * .08f; if (Slow > Budget * 1.12f && Scale > .5f) Scale = std::max(.5f, Scale - .05f), Slow = Budget, Fresh = true; else if (Slow < Budget * .85f && Scale < 1) Scale = std::min(1.f, Scale + .05f), Slow = Budget, Fresh = true; }
    Program Build(const Game& G, const char* Name, std::initializer_list<const char*> Vs, std::initializer_list<const char*> Fs, const char* Define = "") {
        Program P; P.Id = glCreateProgram(); auto Part = [&](GLenum Kind, std::initializer_list<const char*> Src) { GLuint S = glCreateShader(Kind); std::string T = Shaders::Head; T.insert(T.find('\n') + 1, Define); for (auto* X : Src) T += X; const char* C = T.c_str(); glShaderSource(S, 1, &C, nullptr), glCompileShader(S); GLint Ok = 0; glGetShaderiv(S, GL_COMPILE_STATUS, &Ok); if (!Ok) { char L[2000]; glGetShaderInfoLog(S, 2000, nullptr, L), G.Log(std::string("Шейдер ") + Name + ": " + L, 2); } glAttachShader(P.Id, S), glDeleteShader(S); };
        Part(GL_VERTEX_SHADER, Vs), Part(GL_FRAGMENT_SHADER, Fs), glLinkProgram(P.Id); GLint Ok = 0; glGetProgramiv(P.Id, GL_LINK_STATUS, &Ok); if (!Ok) { char L[2000]; glGetProgramInfoLog(P.Id, 2000, nullptr, L), G.Log(std::string("Программа ") + Name + ": " + L, 2); }
        glUseProgram(P.Id); if (GLuint I = glGetUniformBlockIndex(P.Id, "Frame"); I != GL_INVALID_INDEX) glUniformBlockBinding(P.Id, I, 0); if (GLuint I = glGetUniformBlockIndex(P.Id, "Kinds"); I != GL_INVALID_INDEX) glUniformBlockBinding(P.Id, I, 1); int U = 0; for (const char* T : {"Patterns", "Shadow", "Lamps", "Skin"}) { if (GLint L = glGetUniformLocation(P.Id, T); L >= 0) glUniform1i(L, U); ++U; } return P;
    }
    static GLuint Texture(GLenum Kind, GLint Min, GLint Mag, GLint Wrap) { GLuint T; glGenTextures(1, &T), glBindTexture(Kind, T), glTexParameteri(Kind, GL_TEXTURE_MIN_FILTER, Min), glTexParameteri(Kind, GL_TEXTURE_MAG_FILTER, Mag), glTexParameteri(Kind, GL_TEXTURE_WRAP_S, Wrap), glTexParameteri(Kind, GL_TEXTURE_WRAP_T, Wrap); return T; }

    void Create(Game& G) { // Всё, что живёт в видеопамяти. Вызывается и после потери контекста
        *this = Renderer(*this, 0); using namespace Shaders; Dead = false; G.Physics.Watched = true; for (auto& P : G.Assets.Pictures) P->Gpu = P->Sent = 0; for (auto& M : G.Assets.Models) M->Sent = 0; G.Ground.Clear();
        PartP = Build(G, "части", {PartVs}, {Shaders::Light, PartFs}), SkinP = Build(G, "картинки", {PartVs}, {Shaders::Light, PartFs}, "#define TEXTURED\n"), CutP = Build(G, "вырезы", {PartVs}, {Shaders::Light, PartFs}, "#define TEXTURED\n#define CUTOUT\n"), DecalP = Build(G, "наклейки", {DecalVs}, {Shaders::Light, PartFs}, "#define TEXTURED\n"), PartShadeP = Build(G, "тень частей", {PartShadeVs}, {Nothing});
        LandP = Build(G, "рельеф", {LandVs}, {Shaders::Light, LandFs}), LandShadeP = Build(G, "тень рельефа", {LandVs}, {Nothing}, "#define SHADE\n"), WetP = Build(G, "вода", {LandVs}, {Shaders::Light, WetFs}, "#define WET\n"), SkyP = Build(G, "небо", {SkyVs}, {SkyFs}), GuiP = Build(G, "интерфейс", {GuiVs}, {GuiFs}), CopyP = Build(G, "увеличение", {SkyVs}, {CopyFs});
        // Формы: по три уровня для круглых, грани остальных - из оболочек физики
        struct Vertex { Vec3 P, N; }; std::vector<Vertex> V; std::vector<uint16_t> I;
        for (int K = 0; K < (int)Shape::Hull; ++K) for (int L = 0; L < 3; ++L) {
            Form& F = Forms[K][L]; F.From = (int)I.size(); const int Side = L == 0 ? 24 : L == 1 ? 12 : 6; auto Ring = [&](float A, float Y, float R, Vec3 N) { Vec3 P{std::cos(A) * R, Y, std::sin(A) * R}; N = Normalize(N); if (Shape(K) == Shape::Cylinder) P = {P.Y, -P.X, P.Z}, N = {N.Y, -N.X, N.Z}; V.push_back({P, N}); return uint16_t(V.size() - 1); };
            if (Shape(K) == Shape::Sphere) { int Rows = Side / 2, Base = (int)V.size(); for (int Y = 0; Y <= Rows; ++Y) for (int X = 0; X <= Side; ++X) { float A = Y * 3.14159265f / Rows, B = X * 6.2831853f / Side; Vec3 N{std::sin(A) * std::cos(B), std::cos(A), std::sin(A) * std::sin(B)}; V.push_back({N / 2, N}); } for (int Y = 0; Y < Rows; ++Y) for (int X = 0; X < Side; ++X) { int A = Base + Y * (Side + 1) + X, B = A + Side + 1; if (Y) for (int Q : {A, A + 1, B + 1}) I.push_back((uint16_t)Q); if (Y < Rows - 1) for (int Q : {A, B + 1, B}) I.push_back((uint16_t)Q); } }
            else if (Shape(K) == Shape::Cylinder || Shape(K) == Shape::Cone) { bool Cone = Shape(K) == Shape::Cone; for (int X = 0; X < Side; ++X) { float A = X * 6.2831853f / Side, B = (X + 1) * 6.2831853f / Side; auto N = [&](float T) { return Vec3{std::cos(T), Cone ? .5f : 0, std::sin(T)}; }; uint16_t D0 = Ring(A, -.5f, .5f, N(A)), D1 = Ring(B, -.5f, .5f, N(B)), U0 = Ring(A, .5f, Cone ? 0 : .5f, N(Cone ? (A + B) / 2 : A)), U1 = Ring(B, .5f, Cone ? 0 : .5f, N(B)); for (int Q : {D0, U0, D1}) I.push_back((uint16_t)Q); if (!Cone) for (int Q : {D1, U0, U1}) I.push_back((uint16_t)Q); uint16_t C = Ring(0, -.5f, 0, {0, -1, 0}), E = Ring(A, -.5f, .5f, {0, -1, 0}), H = Ring(B, -.5f, .5f, {0, -1, 0}); for (int Q : {C, E, H}) I.push_back((uint16_t)Q); if (!Cone) { C = Ring(0, .5f, 0, {0, 1, 0}), E = Ring(A, .5f, .5f, {0, 1, 0}), H = Ring(B, .5f, .5f, {0, 1, 0}); for (int Q : {C, H, E}) I.push_back((uint16_t)Q); } } }
            else if (L) { F = Forms[K][0]; continue; } else { const Hull& H = Hull::Get(Shape(K)); for (size_t Q = 0; Q < H.Normals.size(); ++Q) { int Base = (int)V.size(); for (int E = H.Start[Q]; E < H.Start[Q + 1]; ++E) V.push_back({H.Points[H.Index[E]], H.Normals[Q]}); for (int E = 1; E + 1 < H.Start[Q + 1] - H.Start[Q]; ++E) for (int T : {0, E, E + 1}) I.push_back(uint16_t(Base + T)); } }
            F.Count = (int)I.size() - F.From;
        }
        glGenVertexArrays(1, &ShapeVao), glGenVertexArrays(1, &EmptyVao), glGenVertexArrays(1, &GuiVao); for (GLuint* B : {&ShapeVbo, &ShapeIbo, &PageBuf, &FlowBuf, &FrameBuf, &KindBuf, &GuiBuf}) glGenBuffers(1, B);
        glBindVertexArray(ShapeVao), glBindBuffer(GL_ARRAY_BUFFER, ShapeVbo), glBufferData(GL_ARRAY_BUFFER, GLsizeiptr(V.size() * sizeof(Vertex)), V.data(), GL_STATIC_DRAW), glVertexAttribPointer(0, 3, GL_FLOAT, 0, 24, nullptr), glVertexAttribPointer(1, 3, GL_FLOAT, 0, 24, (void*)12), glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, ShapeIbo), glBufferData(GL_ELEMENT_ARRAY_BUFFER, GLsizeiptr(I.size() * 2), I.data(), GL_STATIC_DRAW); for (int A : {0, 1, 2, 3}) glEnableVertexAttribArray(A); glVertexAttribDivisor(2, 1), glVertexAttribDivisor(3, 1);
        glBindVertexArray(GuiVao), glBindBuffer(GL_ARRAY_BUFFER, GuiBuf); for (int A = 0; A < 6; ++A) glEnableVertexAttribArray(A), glVertexAttribDivisor(A, 1); glBindVertexArray(0);
        float Kinds[80][4] = {}; for (int K = 0; K < (int)Material::Count; ++K) { auto& M = Materials[K]; Vec3 C = M.Color * M.Color; float R[8] = {C.X, C.Y, C.Z, 1, (float)M.Pattern, M.Rough, M.Shine, M.Glow}; std::copy_n(R, 4, Kinds[K]), std::copy_n(R + 4, 4, Kinds[40 + K]); } Vec3 Wc = G.Land->Water; Kinds[1][0] = Wc.X * Wc.X, Kinds[1][1] = Wc.Y * Wc.Y, Kinds[1][2] = Wc.Z * Wc.Z, Kinds[1][3] = G.Land->Clear; glBindBuffer(GL_UNIFORM_BUFFER, KindBuf), glBufferData(GL_UNIFORM_BUFFER, sizeof(Kinds), Kinds, GL_STATIC_DRAW);
        glActiveTexture(GL_TEXTURE3); Patterns Art(PatternSide); PatternTex = Texture(GL_TEXTURE_2D_ARRAY, GL_LINEAR_MIPMAP_LINEAR, GL_LINEAR, GL_REPEAT), glTexImage3D(GL_TEXTURE_2D_ARRAY, 0, GL_RGBA8, PatternSide, PatternSide, Patterns::Count, 0, GL_RGBA, GL_UNSIGNED_BYTE, Art.Data.data()), glGenerateMipmap(GL_TEXTURE_2D_ARRAY); if (const char* E = (const char*)glGetString(GL_EXTENSIONS); E && std::strstr(E, "texture_filter_anisotropic")) glTexParameterf(GL_TEXTURE_2D_ARRAY, 0x84FE, 4); // Чёткость под острым углом
        ShadowTex = Texture(GL_TEXTURE_2D, GL_LINEAR, GL_LINEAR, GL_CLAMP_TO_EDGE), glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_COMPARE_MODE, GL_COMPARE_REF_TO_TEXTURE), glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_COMPARE_FUNC, GL_LEQUAL), glTexImage2D(GL_TEXTURE_2D, 0, GL_DEPTH_COMPONENT16, ShadowSide * 2, ShadowSide, 0, GL_DEPTH_COMPONENT, GL_UNSIGNED_SHORT, nullptr); ShadowMade = ShadowSide;
        glGenFramebuffers(1, &ShadowFbo), glBindFramebuffer(GL_FRAMEBUFFER, ShadowFbo), glFramebufferTexture2D(GL_FRAMEBUFFER, GL_DEPTH_ATTACHMENT, GL_TEXTURE_2D, ShadowTex, 0); const GLenum None = GL_NONE; glDrawBuffers(1, &None), glReadBuffer(GL_NONE); if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) G.Log("Карта теней не поддерживается", 1), Shadows = false;
        LampTex = Texture(GL_TEXTURE_2D, GL_NEAREST, GL_NEAREST, GL_CLAMP_TO_EDGE), glTexImage2D(GL_TEXTURE_2D, 0, GL_RG32UI, 16, 144, 0, GL_RG_INTEGER, GL_UNSIGNED_INT, nullptr); LetterTex = Texture(GL_TEXTURE_2D, GL_LINEAR, GL_LINEAR, GL_CLAMP_TO_EDGE); WhiteTex = Texture(GL_TEXTURE_2D, GL_NEAREST, GL_NEAREST, GL_REPEAT); const uint32_t White = ~0u; glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, 1, 1, 0, GL_RGBA, GL_UNSIGNED_BYTE, &White); Bits.assign(16 * 144 * 2, 0);
    }
    Renderer(const Renderer& B, int) :  Scale(B.Scale), Budget(B.Budget), Far(B.Far), Small(B.Small), Shadows(B.Shadows), ShadowSide(B.ShadowSide), ShadowNear(B.ShadowNear), ShadowFar(B.ShadowFar), Occlude(B.Occlude), Reuse(B.Reuse), Time(B.Time), PatternSide(B.PatternSide) {}
public:
    Renderer() = default; Renderer& operator=(const Renderer&) = default;
private:
    void Canvas(int W, int H) { // Картинка мира в уменьшенном размере
        if (W == SceneW && H == SceneH) return; if (SceneFbo) glDeleteFramebuffers(1, &SceneFbo), glDeleteTextures(1, &SceneTex), glDeleteRenderbuffers(1, &SceneDepth);
        SceneW = W, SceneH = H, SceneTex = Texture(GL_TEXTURE_2D, GL_LINEAR, GL_LINEAR, GL_CLAMP_TO_EDGE), glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, W, H, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr); glGenRenderbuffers(1, &SceneDepth), glBindRenderbuffer(GL_RENDERBUFFER, SceneDepth), glRenderbufferStorage(GL_RENDERBUFFER, GL_DEPTH_COMPONENT24, W, H);
        glGenFramebuffers(1, &SceneFbo), glBindFramebuffer(GL_FRAMEBUFFER, SceneFbo), glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, SceneTex, 0), glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_DEPTH_ATTACHMENT, GL_RENDERBUFFER, SceneDepth);
    }

    // ---------- Страницы стоящих частей ----------
    static uint64_t KeyOf(const Body& B) { int L = 0; while (L < 7 && B.Radius > float(32 << L)) ++L; float C = float(64 << L); auto At = [&](float V) { return uint64_t(int64_t(std::floor(V / C)) & 0xFFFF); }; return At(B.Place.X) | At(B.Place.Y) << 16 | At(B.Place.Z) << 32 | uint64_t(L) << 48 | uint64_t((int)B.Kind) << 56; }
    int Fresh1(uint64_t Key, int Kind, int Host) { int I; if (Free.empty()) I = (int)Book.size(), Book.emplace_back(); else I = Free.back(), Free.pop_back(); Page& P = Book[I]; P.Key = Key, P.Kind = Kind, P.Host = Host, P.Count = P.Coarse = 0, P.Next = -1, P.Used = P.Dirty = true; return I; }
    void Put(int Id, int Page0) { Page& P = Book[Page0]; P.Ids[P.Count] = Id, Where[Id] = {Page0, P.Count++}, P.Dirty = true; }
    void Shelve(int Id, const Body& B) {
        uint64_t K = KeyOf(B); auto [It, New] = Shelf.emplace(K, -1); int I = It->second; while (I >= 0 && Book[I].Count == Fill) I = Book[I].Next;
        if (I < 0) { I = Fresh1(K, (int)B.Kind, -1), Book[I].Next = It->second, It->second = I; } Put(Id, I);
    }
    void Take(int Id) { // Убрать часть со страницы
        Spot& S = Where[Id]; if (S.Page < 0) return; Page& P = Book[S.Page]; int L = P.Ids[--P.Count]; P.Ids[S.At] = L, Where[L].At = S.At, P.Dirty = true; const int I = S.Page; S = {};
        if (!P.Count && P.Host < 0) { auto It = Shelf.find(P.Key); if (It->second == I) { if (P.Next < 0) Shelf.erase(It); else It->second = P.Next; } else { int K = It->second; while (Book[K].Next != I) K = Book[K].Next; Book[K].Next = P.Next; } P.Used = false, Free.push_back(I); }
    }
    void Bake(const World& W, int I, std::vector<Item>& Out) { // Записать страницу: крупные части первыми, чтобы вдали хватало начала списка, и укрупнённые коробки для совсем дальних
        Page& P = Book[I]; P.Dirty = false; const auto* Frames = P.Host >= 0 ? W.FramesOf(P.Host) : nullptr; std::sort(P.Ids, P.Ids + P.Count, [&](int A, int B) { float X = W.All()[A].Radius, Y = W.All()[B].Radius; return X != Y ? X > Y : A < B; }); P.Low = {1e30f, 1e30f, 1e30f}, P.High = -P.Low; Out.assign(PageSize, {});
        struct Bit { uint32_t Code; int K; Vec3 Low, High; }; std::vector<Bit> Near(P.Count);
        for (int K = 0; K < P.Count; ++K) {
            const Body& B = W[P.Ids[K]]; Where[P.Ids[K]].At = K, P.Size[K] = B.Radius; Frame F{B.Place, B.Rotation}; Vec3 L = B.Low, H = B.High; if (Frames) { F = (*Frames)[B.Rank]; Vec3 R{B.Radius, B.Radius, B.Radius}; L = F.Position - R, H = F.Position + R; }
            Out[K] = Make(F.Position, F.Rotation, B.Size, B.Color, 1, B.Material), P.Low = Min(P.Low, L), P.High = Max(P.High, H), Near[K] = {0, K, L, H};
        }
        P.Coarse = 0; if (P.Count < 24 || P.Host >= 0) return; // Вдали каждые 16 соседних частей рисуем одной коробкой, если она в основном заполнена
        Vec3 S = Inverse(Max(P.High - P.Low, {1e-3f, 1e-3f, 1e-3f})) * 15.f; auto Part = [](uint32_t X) { X = (X | X << 4) & 0xC3; return (X | X << 2) & 0x249; }; for (Bit& B : Near) { Vec3 C = ((B.Low + B.High) / 2 - P.Low) * S; B.Code = Part((uint32_t)C.X) | Part((uint32_t)C.Z) << 1 | Part((uint32_t)C.Y) << 2; } std::sort(Near.begin(), Near.end(), [](auto& A, auto& B) { return A.Code != B.Code ? A.Code < B.Code : A.K < B.K; });
        for (int From = 0; From < P.Count; From += 16) { int To = std::min(From + 16, P.Count); Vec3 L{1e30f, 1e30f, 1e30f}, H = -L, C; float Sum = 0, Vol = 0; for (int K = From; K < To; ++K) { const Body& B = W.All()[P.Ids[Near[K].K]]; L = Min(L, Near[K].Low), H = Max(H, Near[K].High); float V = B.Size.X * B.Size.Y * B.Size.Z, A = B.Radius * B.Radius; Vol += V, C += B.Color * A, Sum += A; } Vec3 D = H - L; if (Vol < D.X * D.Y * D.Z * .25f) { P.Coarse = 0; return; } Out[Fill + P.Coarse++] = Make((L + H) / 2, {}, D, C / Sum, 1, W.All()[P.Ids[0]].Material); }
    }
    static float Clear(const Game& G, int I, const Body& B) { Part* P = G.Of(I); return 1 - (1 - B.Transparency) * (1 - (P ? std::clamp(P->Hidden, 0.f, 1.f) : 0)); }
    void Sort(const Game& G, int I) { // Решить, где живёт часть: страница, прозрачные, модели, движущиеся
        const World& W = G.Physics; const Body& B = W.All()[I]; Take(I), Glassy.erase(I), Meshy.erase(I), Walls.erase(I); if (!B.Alive) return;
        W[I]; if (Clear(G, I, B) > .003f) { Glassy.insert(I); return; } if (B.Kind == Shape::Hull) { Meshy.insert(I); return; }
        const Body& H = W.All()[B.Host]; if (H.Set >= 0 && W.PartsOf(B.Host)->size() > Crowd) return; // Большие сборки - отдельно
        if (!H.Idle()) return; Shelve(I, B); if (B.Fixed && (B.Kind == Shape::Box || B.Kind == Shape::Plane) && B.Radius > 6 && std::max({B.Size.X * B.Size.Y, B.Size.Y * B.Size.Z, B.Size.X * B.Size.Z}) > 60) Walls.insert(I);
    }
    static constexpr size_t Crowd = 48; // Сборки крупнее рисуются своими страницами в осях корня
    void Gather(const Game& G, int R) { // Страницы большой сборки
        const World& W = G.Physics; Drop(R); const auto* P = W.PartsOf(R); if (!P || P->size() <= Crowd || !W.All()[R].Alive || W.All()[R].Host != R) return; auto& L = Crowds[R]; int Last[(int)Shape::Count]; std::fill_n(Last, (int)Shape::Count, -1); std::vector<int> Order = *P; const auto& F = *W.FramesOf(R); std::sort(Order.begin(), Order.end(), [&](int A, int B) { const Vec3 &X = F[W.All()[A].Rank].Position, &Y = F[W.All()[B].Rank].Position; auto Q = [](Vec3 V) { return std::array<int, 3>{(int)std::floor(V.Y / 24), (int)std::floor(V.X / 24), (int)std::floor(V.Z / 24)}; }; auto Qx = Q(X), Qy = Q(Y); return Qx != Qy ? Qx < Qy : A < B; });
        for (int I : Order) { const Body& B = W.All()[I]; if (B.Kind == Shape::Hull || Clear(G, I, B) > .003f) continue; int& T = Last[(int)B.Kind]; if (T < 0 || Book[T].Count == Fill) T = Fresh1(0, (int)B.Kind, R), L.push_back(T); Put(I, T); }
    }
    void Drop(int R) { auto It = Crowds.find(R); if (It == Crowds.end()) return; for (int I : It->second) { Page& P = Book[I]; for (int K = 0; K < P.Count; ++K) if (Where[P.Ids[K]].Page == I) Where[P.Ids[K]] = {}; P.Count = 0, P.Used = false, Free.push_back(I); } Crowds.erase(It); }
    void Refresh(Game& G) { // Учесть всё, что изменилось в мире с прошлого кадра
        World& W = G.Physics; if (Epoch != W.Epoch) { Epoch = W.Epoch; Book.clear(), Free.clear(), Shelf.clear(), Crowds.clear(), Where.clear(), Glassy.clear(), Meshy.clear(), Walls.clear(), W.Altered = W.Ids(), Fresh = true; }
        if (Where.size() < W.All().size()) Where.resize(W.All().size() + 256);
        if (!W.Altered.empty()) {
            std::vector<int> A; A.swap(W.Altered); std::sort(A.begin(), A.end()), A.erase(std::unique(A.begin(), A.end()), A.end()); std::set<int> Big;
            for (int I : A) { const Body& B = W.All()[I]; if (B.Alive && B.Host == I && B.Set >= 0) { const auto& P = *W.PartsOf(I); if (P.size() > Crowd) { auto It = Crowds.find(I); size_t N = 0; if (It != Crowds.end()) for (int K : It->second) N += Book[K].Count; if (It == Crowds.end() || Changed(W, I)) Big.insert(I); } else for (int K : P) Sort(G, K); } else { if (!B.Alive || B.Host == I) Drop(I); if (B.Alive && B.Host != I && W.PartsOf(I)->size() > Crowd) Big.insert(B.Host); Sort(G, I); } }
            for (int R : Big) { if (const auto* P = W.PartsOf(R)) for (int K : *P) Sort(G, K); Gather(G, R), Looked[R] = Peak(W, R); }
        }
        std::vector<Item> Line; bool Grown = Book.size() > PageRoom; if (Grown) { PageRoom = std::max(Book.size() * 3 / 2, size_t(64)), glBindBuffer(GL_ARRAY_BUFFER, PageBuf), glBufferData(GL_ARRAY_BUFFER, GLsizeiptr(PageRoom * PageSize * 32), nullptr, GL_DYNAMIC_DRAW); }
        glBindBuffer(GL_ARRAY_BUFFER, PageBuf); for (size_t I = 0; I < Book.size(); ++I) if (Book[I].Used && (Book[I].Dirty || Grown)) Bake(W, (int)I, Line), glBufferSubData(GL_ARRAY_BUFFER, GLintptr(I * PageSize * 32), PageSize * 32, Line.data()), ++Stats.Pages;
        for (size_t I = 0; I + 2 < G.Ground.Retired.size(); I += 3) glDeleteVertexArrays(1, &G.Ground.Retired[I]), glDeleteBuffers(2, &G.Ground.Retired[I + 1]); G.Ground.Retired.clear();
    }
    std::unordered_map<int, uint32_t> Looked; static uint32_t Peak(const World& W, int R) { uint32_t L = 0; for (int K : *W.PartsOf(R)) L = std::max(L, W.All()[K].Look); return L + (uint32_t)W.PartsOf(R)->size() * 2654435761u; } bool Changed(const World& W, int R) { auto It = Looked.find(R); return It == Looked.end() || It->second != Peak(W, R); }

    // ---------- Отбор видимого ----------
    void Cover(const Game& G, const Mat4& V, const Funnel& See, Vec3 Eye) { // Самые крупные заслоны: стены и толща рельефа
        Curtain.Start(V); if (!Occlude) return; struct Big { float Score; int Id; const std::pair<Vec3, Vec3>* Box; }; std::vector<Big> All; const World& W = G.Physics;
        for (int I : Walls) { const Body& B = W.All()[I]; if (!See.Sees(B.Place, B.Radius)) continue; Vec3 D = B.Place - Eye; float L = std::max(Dot(D, D), 1.f); if (Away(B.Low, B.High, Eye) < 1) continue; Vec3 S = B.Size; All.push_back({std::max({S.X * S.Y, S.Y * S.Z, S.X * S.Z}) / L, I, nullptr}); }
        for (Patch* P : G.Ground.Shown) if (P->Level < 3 && See.Sees(P->Low, P->High)) for (auto& B : P->Blocks) { Vec3 D = (B.first + B.second) / 2 - Eye, S = B.second - B.first; float L = std::max(Dot(D, D), 1.f); if (S.Y > 6 && Away(B.first, B.second, Eye) > 1) All.push_back({S.Y * S.X / L, -1, &B}); }
        size_t N = std::min<size_t>(All.size(), 72); std::partial_sort(All.begin(), All.begin() + N, All.end(), [](auto& A, auto& B) { return A.Score > B.Score; });
        for (size_t I = 0; I < N; ++I) if (All[I].Box) Curtain.Add(All[I].Box->first, All[I].Box->second); else { const Body& B = W.All()[All[I].Id]; Vec3 C[8]; for (int K = 0; K < 8; ++K) C[K] = B.Place + B.Basis * (B.Size * Vec3{K & 1 ? .5f : -.5f, K & 2 ? .5f : -.5f, K & 4 ? .5f : -.5f}); Curtain.Add(C); }
    }
    void Collect(const World& W, const Funnel& See, Vec3 Eye, float Zoom, std::vector<Shot>& Out, bool Main) { // Видимые страницы и сколько частей с них рисовать
        for (size_t I = 0; I < Book.size(); ++I) {
            const Page& P = Book[I]; if (!P.Used || !P.Count) continue; Vec3 L = P.Low, H = P.High; if (P.Host >= 0) { const Body& B = W.All()[P.Host]; Vec3 C = B.Place + B.Basis * ((L + H) / 2), E = (H - L) / 2; const Mat3& M = B.Basis; Vec3 R{std::fabs(M.A.X) * E.X + std::fabs(M.B.X) * E.Y + std::fabs(M.C.X) * E.Z, std::fabs(M.A.Y) * E.X + std::fabs(M.B.Y) * E.Y + std::fabs(M.C.Y) * E.Z, std::fabs(M.A.Z) * E.X + std::fabs(M.B.Z) * E.Y + std::fabs(M.C.Z) * E.Z}; L = C - R, H = C + R; }
            if (!See.Sees(L, H)) continue; float D = Main ? Away(L, H, Eye) : 1; if (D > Far) continue; if (Main && Occlude && Curtain.Hides(L, H)) { ++Stats.Hidden; continue; }
            float Px = Zoom / std::max(D, 1.f); if (Main && P.Coarse && Length(H - L) * Px < 90) { Out.push_back({(int)I, P.Coarse, true, D}); continue; } // Вся страница меньше 90 точек - хватит укрупнённых коробок
            int N = int(std::upper_bound(P.Size, P.Size + P.Count, Small / Px, [](float V, float S) { return S < V; }) - P.Size); if (N) Out.push_back({(int)I, N, false, D});
        }
        if (Main) std::sort(Out.begin(), Out.end(), [](auto& A, auto& B) { return A.Away < B.Away; }); // Ближние первыми: дальние пиксели за ними не считаются
    }
    void Pages(const World& W, const std::vector<Shot>& Shots, Program& P, bool Shade) {
        int Host = -1; for (auto& S : Shots) { const Page& G = Book[S.Page]; if (G.Host != Host) Host = G.Host, Root(P, Host < 0 ? Frame{} : Frame{W.All()[Host].Place, W.All()[Host].Rotation}); const float Px = Lens / std::max(S.Away, 1.f) * G.Size[0]; const Form& F = Forms[S.Coarse ? 0 : G.Kind][Shade ? 1 : Px > 60 ? 0 : Px > 12 ? 1 : 2]; Items(PageBuf, size_t(S.Page) * PageSize + (S.Coarse ? Fill : 0)), glDrawElementsInstanced(GL_TRIANGLES, F.Count, GL_UNSIGNED_SHORT, (void*)(intptr_t(F.From) * 2), S.Count); if (Shade) ++Stats.ShadowDraws; else ++Stats.Draws, ++Stats.Shown, Stats.Triangles += F.Count / 3 * S.Count, Stats.Parts += S.Count; }
        if (Host != -1) Root(P, {});
    }
    void Moving(Game& G, const Funnel& See, Vec3 Eye) { // Движущиеся и прозрачные части, модели: переписываются каждый кадр
        const World& W = G.Physics; std::vector<Item> Kinds[(int)Shape::Hull]; auto Add = [&](Vec3 P, Quat Q, const Body& B) { float D = std::max(Length(P - Eye) - B.Radius, 1.f); if (D > Far || B.Radius * Lens / D < Small || !See.Sees(P, B.Radius)) return; Kinds[(int)B.Kind].push_back(Make(P, Q, B.Size, B.Color, 1, B.Material)); };
        for (int R : W.Moving()) { const Body& B = W.All()[R]; const auto* P = W.PartsOf(R); if (!P) { if (B.Kind != Shape::Hull && !Glassy.count(R)) Add(B.Place, B.Rotation, B); continue; } if (P->size() > Crowd) continue; const auto& F = *W.FramesOf(R); for (size_t K = 0; K < P->size(); ++K) { int I = (*P)[K]; const Body& C = W.All()[I]; if (C.Kind != Shape::Hull && !Glassy.count(I)) Add(B.Place + B.Basis * F[K].Position, B.Rotation * F[K].Rotation, C); } }
        for (int K = 0; K < (int)Shape::Hull; ++K) if (!Kinds[K].empty()) Runs.push_back({K, (int)Flow.size(), (int)Kinds[K].size(), false}), Flow.insert(Flow.end(), Kinds[K].begin(), Kinds[K].end()), Stats.Moving += (int)Kinds[K].size();
        struct Glass { float D; int I; }; std::vector<Glass> Panes; struct Thing { int Model, Level, Skin, I; }; std::vector<Thing> Things;
        for (int I : Glassy) { const Body& B = W[I]; float A = 1 - Clear(G, I, B); if (A > .004f && See.Sees(B.Place, B.Radius) && !(Occlude && Curtain.Hides(B.Low, B.High))) Panes.push_back({Length(B.Place - Eye), I}); }
        for (int I : Meshy) { const Body& B = W[I]; float D = std::max(Length(B.Place - Eye) - B.Radius, 1.f), Px = B.Radius * Lens / D; if (D > Far || Px < Small || !See.Sees(B.Place, B.Radius) || (Occlude && Curtain.Hides(B.Low, B.High))) continue; const auto& M = *G.Assets.Models[B.Model]; int L = 0; while (L + 1 < (int)M.Data.Levels.size() && M.Data.Levels[L + 1].Error * Px * 2 < 1.2f) ++L; Things.push_back({B.Model, L, B.Skin, I}); } // Уровень модели: ошибка меньше точки экрана
        std::sort(Things.begin(), Things.end(), [](auto& A, auto& B) { return std::tie(A.Model, A.Level, A.Skin, A.I) < std::tie(B.Model, B.Level, B.Skin, B.I); }); for (auto& T : Things) { const Body& B = W.All()[T.I]; if (Runs.empty() || Runs.back().Model != T.Model || Runs.back().Level != T.Level || Runs.back().Skin != T.Skin) Runs.push_back({0, (int)Flow.size(), 0, false, T.Model, T.Level, T.Skin}); Flow.push_back(Make(B.Place, B.Rotation, B.Size, B.Color, 1, B.Material)), ++Runs.back().Count; }
        std::sort(Panes.begin(), Panes.end(), [](auto& A, auto& B) { return A.D > B.D; }); for (auto& P : Panes) { const Body& B = W.All()[P.I]; bool Mesh = B.Kind == Shape::Hull; Run N{Mesh ? 0 : (int)B.Kind, (int)Flow.size(), 0, true, Mesh ? B.Model : 0, 0, Mesh ? B.Skin : 0}; if (Runs.empty() || !Runs.back().Clear || Runs.back().Shape != N.Shape || Runs.back().Model != N.Model || Runs.back().Skin != N.Skin) Runs.push_back(N); Flow.push_back(Make(B.Place, B.Rotation, B.Size, B.Color, 1 - Clear(G, P.I, B), B.Material)), ++Runs.back().Count; }
    }
    void Runs3(Program&, bool Clear) { for (auto& R : Runs) if (R.Clear == Clear && !R.Model && R.Shape >= 0) { const Form& F = Forms[R.Shape][R.Count > 400 ? 1 : 0]; Items(FlowBuf, R.From), glDrawElementsInstanced(GL_TRIANGLES, F.Count, GL_UNSIGNED_SHORT, (void*)(intptr_t(F.From) * 2), R.Count), ++Stats.Draws, Stats.Triangles += F.Count / 3 * R.Count, Stats.Parts += R.Count; } }

    // ---------- Модели, картинки, наклейки ----------
    GLuint Picture(Game& G, int I) { // Текстура по номеру: загружается при первом показе
        if (I <= 0 || I >= (int)G.Assets.Pictures.size()) return WhiteTex; auto& P = *G.Assets.Pictures[I]; if (!P.Ready) return WhiteTex;
        if (P.Sent != P.Version && !P.Data.Empty()) { if (P.Gpu) glDeleteTextures(1, &P.Gpu); Image* S = &P.Data; Image Less; while (std::max(S->Width, S->Height) > 1024) Less = S->Half(), S = &Less; P.Gpu = Texture(GL_TEXTURE_2D, GL_LINEAR_MIPMAP_LINEAR, GL_LINEAR, GL_REPEAT), glPixelStorei(GL_UNPACK_ALIGNMENT, 1), glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, S->Width, S->Height, 0, GL_RGBA, GL_UNSIGNED_BYTE, S->Data.data()), glGenerateMipmap(GL_TEXTURE_2D), P.Sent = P.Version, PictureBytes += size_t(S->Width) * S->Height * 16 / 3; }
        return P.Gpu ? P.Gpu : WhiteTex;
    }
    Shell* Loaded(Game& G, int I) { // Модель в видеопамяти: вершина 16 байт
        if ((int)Shells.size() <= I) Shells.resize(I + 16); Shell& S = Shells[I]; auto& M = *G.Assets.Models[I]; if (!M.Ready || M.Data.Empty()) return nullptr; if (S.Version == M.Version) return &S;
        struct Vertex { int16_t P[4]; int8_t N[4]; uint16_t Uv[2]; }; std::vector<Vertex> V; for (auto& X : M.Data.Vertices) { auto T = [](float A) { return int16_t(std::clamp(A, -1.f, 1.f) * 32767); }; auto T8 = [](float A) { return int8_t(std::clamp(A, -1.f, 1.f) * 127); }; V.push_back({{T(X.P.X), T(X.P.Y), T(X.P.Z), 0}, {T8(X.N.X), T8(X.N.Y), T8(X.N.Z), 0}, {Half(X.U), Half(X.V)}}); }
        std::vector<uint32_t> Ix; S.Start.clear(); for (auto& L : M.Data.Levels) S.Start.push_back((int)Ix.size()), Ix.insert(Ix.end(), L.Index.begin(), L.Index.end()); if (!S.Vao) glGenVertexArrays(1, &S.Vao), glGenBuffers(1, &S.Vbo), glGenBuffers(1, &S.Ibo);
        glBindVertexArray(S.Vao), glBindBuffer(GL_ARRAY_BUFFER, S.Vbo), glBufferData(GL_ARRAY_BUFFER, GLsizeiptr(V.size() * 16), V.data(), GL_STATIC_DRAW), glVertexAttribPointer(0, 3, GL_SHORT, GL_TRUE, 16, nullptr), glVertexAttribPointer(1, 3, GL_BYTE, GL_TRUE, 16, (void*)8), glVertexAttribPointer(4, 2, GL_HALF_FLOAT, 0, 16, (void*)12), glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, S.Ibo), glBufferData(GL_ELEMENT_ARRAY_BUFFER, GLsizeiptr(Ix.size() * 4), Ix.data(), GL_STATIC_DRAW); for (int A : {0, 1, 2, 3, 4}) glEnableVertexAttribArray(A); glVertexAttribDivisor(2, 1), glVertexAttribDivisor(3, 1); S.Version = M.Version, ModelBytes += V.size() * 16 + Ix.size() * 4; return &S;
    }
    void Models(Game& G, bool Clear, Program* Shade = nullptr) {
        for (auto& R : Runs) if (R.Model && (R.Clear == Clear || Shade)) {
            Shell* S = Loaded(G, R.Model); if (!S) continue; auto& M = *G.Assets.Models[R.Model]; auto& L = M.Data.Levels[std::min<size_t>(R.Level, M.Data.Levels.size() - 1)]; glBindVertexArray(S->Vao), Items(FlowBuf, R.From); const int Base = S->Start[std::min<size_t>(R.Level, S->Start.size() - 1)];
            if (Shade) { glDrawElementsInstanced(GL_TRIANGLES, (int)L.Index.size(), GL_UNSIGNED_INT, (void*)(intptr_t(Base) * 4), R.Count), ++Stats.ShadowDraws; continue; }
            for (auto& P : L.Parts) { int Pic = R.Skin ? R.Skin : P.Picture >= 0 && P.Picture < (int)M.Skins.size() ? M.Skins[P.Picture] : 0; bool Cut = Pic && G.Assets.Pictures[Pic]->Clear && !Clear; Program& Q = Cut ? CutP : SkinP; Use(Q), Root(Q, {}); glUniform4f(At(Q, "SkinTint"), P.Color.X, P.Color.Y, P.Color.Z, Pic ? 1 : 0), glBindTexture(GL_TEXTURE_2D, Picture(G, Pic)); if (Cut) glDisable(GL_CULL_FACE); glDrawElementsInstanced(GL_TRIANGLES, P.Count, GL_UNSIGNED_INT, (void*)(intptr_t(Base + P.From) * 4), R.Count); if (Cut) glEnable(GL_CULL_FACE); ++Stats.Draws, Stats.Triangles += P.Count / 3 * R.Count; } Stats.Parts += R.Count;
        }
    }
    struct Group { int Skin; float U, V; int From, Count; }; std::vector<Group> Sheets;
    void Decals(Game& G, const Funnel& See, Vec3 Eye) { // Наклейки одной картинки рисуются одним вызовом
        Sheets.clear(); struct One { int Skin; float U, V; Item It; }; std::vector<One> All;
        for (Decal* D : G.Decals) { auto* P = D->Parent(); if (!P || !P->IsA("BasePart") || D->Transparency >= 1 || !D->Skin || !G.Assets.Pictures[D->Skin]->Ready) continue; int I = static_cast<Part*>(P)->Body; if (I < 0) continue; const Body& B = G.Physics[I]; float L = std::max(Length(B.Place - Eye) - B.Radius, 1.f); if (L > Far || B.Radius * Lens / L < 2 || !See.Sees(B.Place, B.Radius)) continue; Vec3 N = B.Basis * FacingAxis(D->Side), H = B.Size / 2; if (Dot(N, Eye - B.Place) < Dot(FacingAxis(D->Side), FacingAxis(D->Side) * H)) continue; // Грань отвёрнута от камеры
            All.push_back({D->Skin, D->TileU, D->TileV, Make(B.Place, B.Rotation, B.Size, D->Tint, 1 - D->Transparency, B.Material == (int)Material::Neon ? B.Material : (int)Material::SmoothPlastic, (int)D->Side)}); }
        std::sort(All.begin(), All.end(), [](auto& A, auto& B) { return std::tie(A.Skin, A.U, A.V) < std::tie(B.Skin, B.U, B.V); }); for (auto& O : All) { if (Sheets.empty() || Sheets.back().Skin != O.Skin || Sheets.back().U != O.U || Sheets.back().V != O.V) Sheets.push_back({O.Skin, O.U, O.V, (int)Flow.size(), 0}); Flow.push_back(O.It), ++Sheets.back().Count; }
    }
    void Stickers(Game& G) { if (Sheets.empty()) return; Use(DecalP), Root(DecalP, {}), glUniform4f(At(DecalP, "SkinTint"), 1, 1, 1, 1), glBindVertexArray(ShapeVao); for (auto& S : Sheets) glUniform2f(At(DecalP, "Tile"), S.U, S.V), glBindTexture(GL_TEXTURE_2D, Picture(G, S.Skin)), Items(FlowBuf, S.From), glDrawArraysInstanced(GL_TRIANGLE_STRIP, 0, 4, S.Count), ++Stats.Draws; }

    // ---------- Рельеф ----------
    void Send(Patch& P) { // Сетка узла - в видеопамять, из оперативной её можно убрать
        if (!P.Gpu[0]) glGenVertexArrays(1, &P.Gpu[0]), glGenBuffers(1, &P.Gpu[1]), glGenBuffers(1, &P.Gpu[2]); glBindVertexArray(P.Gpu[0]), glBindBuffer(GL_ARRAY_BUFFER, P.Gpu[1]), glBufferData(GL_ARRAY_BUFFER, GLsizeiptr(P.Vertices.size() * 12), P.Vertices.data(), GL_STATIC_DRAW), glVertexAttribIPointer(0, 3, GL_UNSIGNED_SHORT, 12, nullptr), glVertexAttribIPointer(1, 2, GL_UNSIGNED_BYTE, 12, (void*)6), glVertexAttribIPointer(2, 4, GL_UNSIGNED_BYTE, 12, (void*)8); for (int A : {0, 1, 2}) glEnableVertexAttribArray(A);
        glBindBuffer(GL_ELEMENT_ARRAY_BUFFER, P.Gpu[2]), glBufferData(GL_ELEMENT_ARRAY_BUFFER, GLsizeiptr(P.Index.size() * 2), P.Index.data(), GL_STATIC_DRAW), P.Sent = P.Version;
    }
    void Ground(const std::vector<Patch*>& Land, Program& P, bool Shade) {
        if (!Shade) LandBytes = 0, Seas = 0; for (Patch* T : Land) { if (!Shade) Seas += T->Sea > 0; if (!T->Land) continue; if (T->Sent != T->Version) Send(*T); LandBytes += T->Bytes(); glBindVertexArray(T->Gpu[0]); Vec3 B = T->Base(); glUniform4f(At(P, "Patch"), B.X, B.Y, B.Z, T->Cell()); int N = T->Land + (Shade ? 0 : T->Skirt); glDrawElements(GL_TRIANGLES, N, GL_UNSIGNED_SHORT, nullptr); if (Shade) ++Stats.ShadowDraws; else ++Stats.Draws, ++Stats.Patches, Stats.Triangles += N / 3; }
    }
    void Sea(const std::vector<Patch*>& Land) { if (!Seas) return; Use(WetP), glDisable(GL_CULL_FACE); for (size_t I = Land.size(); I--;) if (Patch* T = Land[I]; T->Sea) { if (T->Sent != T->Version) Send(*T); glBindVertexArray(T->Gpu[0]); Vec3 B = T->Base(); glUniform4f(At(WetP, "Patch"), B.X, B.Y, B.Z, T->Cell()), glDrawElements(GL_TRIANGLES, T->Sea, GL_UNSIGNED_SHORT, (void*)(intptr_t(T->Land + T->Skirt) * 2)), ++Stats.Draws, Stats.Triangles += T->Sea / 3; } glEnable(GL_CULL_FACE); }

    // ---------- Свет ----------
    static uint32_t Lamps(const Game& G) { uint32_t H = (uint32_t)G.Lights.size(); for (auto* L : G.Lights) { auto F = [&](float V) { uint32_t U; std::memcpy(&U, &V, 4), H = (H ^ U) * 16777619u; }; F(L->Brightness * L->On), F(L->Range), F(L->Tint.R), F(L->Tint.G), F(L->Tint.B), F(L->Angle); } return H; }
    void Uniforms(const Game& G, const Mat4& V, const Frame& Eye, const Mat3& Axes, Vec3 Sun, int W, int H) {
        auto Set = [](float* D, Vec3 V, float A) { D[0] = V.X, D[1] = V.Y, D[2] = V.Z, D[3] = A; }; const Sky& S = *G.Light; auto Sq = [](Color C, float K) { return Vec3{C.R * C.R, C.G * C.G, C.B * C.B} * K; }; float Day = std::clamp(std::sin((S.Hour - 6) / 12 * 3.14159265f) * 4 + .3f, .03f, 1.f); Now.View = V;
        Set(Now.Eye, Eye.Position, 1), Set(Now.Front, Axes.C * -1, 0), Set(Now.SunWay, Sun, 0), Set(Now.SunTint, Sq(S.SunTint, S.Brightness * .85f * Day), 0), Set(Now.SkyTint, Sq(S.Ambient, 1.9f * (.15f + .85f * Day)), 0), Set(Now.EarthTint, Sq(S.Ambient, .95f * (.15f + .85f * Day)), 0), Set(Now.FogTint, Sq(S.Fog, .06f + .94f * Day), 0), Set(Now.SkyTop, Sq(S.Top, .04f + .96f * Day), 0); float End = std::max(std::min(S.FogEnd, Far), S.FogStart + 1); Set(Now.FogAt, {S.FogStart, 1 / (End - S.FogStart), 0}, 0);
        Set(Now.Screen, {(float)W, (float)H, 16.f / W}, 9.f / H), Set(Now.Extra, {Shadows && S.Shadows ? 1.f : 0.f, 1.f / ShadowSide, 0}, Time), Set(Now.Water, {1, 1, G.Land->Wave}, G.Land->WaveSpeed);
    }
    void Light(const Game& G, const Mat4& V, const Funnel& See, float Focal, float Aspect) { // Лампы раскладываются по клеткам экрана 16x9 и 16 слоям глубины
        if (G.Lights.empty()) return; struct One { float Score; const LightSource* L; Vec3 P, D; float R; }; std::vector<One> All; Vec3 Eye{Now.Eye[0], Now.Eye[1], Now.Eye[2]};
        for (auto* L : G.Lights) { auto* P = L->Parent(); if (!L->On || !P || !P->IsA("BasePart") || static_cast<const Part*>(P)->Body < 0) continue; const Body& B = G.Physics[static_cast<const Part*>(P)->Body]; float R = std::clamp(L->Range, .1f, 200.f); if (!See.Sees(B.Place, R)) continue; float D = std::max(Length(B.Place - Eye) - R, 1.f); if (D < Far) All.push_back({L->Brightness * R / D, L, B.Place, B.Basis * FacingAxis(L->Side), R}); }
        std::sort(All.begin(), All.end(), [](auto& A, auto& B) { return A.Score > B.Score; }); if (All.size() > 64) All.resize(64); std::fill(Bits.begin(), Bits.end(), 0u);
        for (size_t I = 0; I < All.size(); ++I) { auto& L = All[I]; const bool Cone = L.L->IsA("SpotLight"); Vec3 T = Vec3{L.L->Tint.R, L.L->Tint.G, L.L->Tint.B}; T = T * T * (L.L->Brightness * 1.6f); float A[4] = {L.P.X, L.P.Y, L.P.Z, 1 / (L.R * L.R)}, B[4] = {T.X, T.Y, T.Z, 0}, C[4] = {L.D.X, L.D.Y, L.D.Z, Cone ? std::cos(std::clamp(L.L->Angle, 1.f, 175.f) * .00872665f) : -2.f}; std::copy_n(A, 4, Now.LampAt[I]), std::copy_n(B, 4, Now.LampTint[I]), std::copy_n(C, 4, Now.LampWay[I]);
            float E[4]; V.Apply(L.P, E); float Z = -E[2], Z0 = std::max(Z - L.R, 1.f), Z1 = Z + L.R; if (Z1 <= 0) continue; int S0 = std::clamp((int)(std::log2(Z0) * 1.5f), 0, 15), S1 = std::clamp((int)(std::log2(std::max(Z1, 1.f)) * 1.5f), 0, 15);
            for (int S = S0; S <= S1; ++S) { float N = std::max(std::max(std::exp2(S / 1.5f), Z0), .5f), M = std::min(std::exp2((S + 1) / 1.5f), Z1); auto Span = [&](float P, float K, int Count, int& From, int& To) { float X0 = std::min((P - L.R) / N, (P - L.R) / M) * K, X1 = std::max((P + L.R) / N, (P + L.R) / M) * K; From = std::clamp((int)std::floor((X0 * .5f + .5f) * Count), 0, Count), To = std::clamp((int)std::floor((X1 * .5f + .5f) * Count) + 1, 0, Count); }; int X0, X1, Y0, Y1; Span(E[0], Focal / Aspect, 16, X0, X1), Span(E[1], Focal, 9, Y0, Y1); for (int Y = Y0; Y < Y1; ++Y) for (int X = X0; X < X1; ++X) Bits[size_t((S * 9 + Y) * 16 + X) * 2 + (I >> 5)] |= 1u << (I & 31); }
        }
        Now.Extra[2] = All.empty() ? 0.f : 1.f; glActiveTexture(GL_TEXTURE2), glBindTexture(GL_TEXTURE_2D, LampTex), glPixelStorei(GL_UNPACK_ALIGNMENT, 4), glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, 16, 144, GL_RG_INTEGER, GL_UNSIGNED_INT, Bits.data()), glActiveTexture(GL_TEXTURE3);
    }
    void Shade(Game& G, Vec3 Eye, Vec3 Front, Vec3 Sun) { // Две карты: ближняя каждый кадр, дальняя - через два на третий, и только если что-то сдвинулось
        const World& W = G.Physics; ++Beat; Mat3 S; S.C = Sun, S.A = Normalize(Cross({0, 1, 0}, Sun)), S.B = Cross(S.C, S.A); glBindFramebuffer(GL_FRAMEBUFFER, ShadowFbo), glEnable(GL_DEPTH_TEST), glDepthFunc(GL_LESS), glDisable(GL_BLEND), glEnable(GL_POLYGON_OFFSET_FILL), glPolygonOffset(1.5f, 3); glEnable(GL_SCISSOR_TEST);
        for (int K = 0; K < 2; ++K) {
            float R = K ? ShadowFar : ShadowNear, Texel = 2 * R / ShadowSide; Vec3 C = S.ToLocal(Eye + Front * (R * .72f)); C = {std::floor(C.X / Texel) * Texel, std::floor(C.Y / Texel) * Texel, std::floor(C.Z / 8) * 8}; Frame F{S * C, Quat::FromMatrix(S)}; Mat4 M = Mat4::Ortho(R, -R - 400, R + 150) * Mat4::View(F); // Сдвиг ровно на целые точки карты: края теней не дрожат
            bool Same = !std::memcmp(&M, &ShadeM[K], sizeof(M)); if (Same && ShadeAt[K] == W.Version && !G.Ground.Stats.Built) continue; if (K && !Same ? false : K && Beat % 3) continue;
            ShadeM[K] = M, ShadeAt[K] = W.Version; const Mat4 Fit{{.5f, 0, 0, 0, 0, .5f, 0, 0, 0, 0, .5f, 0, .5f, .5f, .5f, 1}}; ShadeUsed[K] = Fit * M; glViewport(K * ShadowSide, 0, ShadowSide, ShadowSide), glScissor(K * ShadowSide, 0, ShadowSide, ShadowSide), glClear(GL_DEPTH_BUFFER_BIT); Funnel See(M);
            std::vector<Shot> Shots; Collect(W, See, Eye, Small / (Texel * (K ? 1.2f : .8f)), Shots, false); Use(PartShadeP), glUniformMatrix4fv(At(PartShadeP, "Sun"), 1, 0, M.M), Root(PartShadeP, {}), glBindVertexArray(ShapeVao), Pages(W, Shots, PartShadeP, true); for (auto& Q : Runs) if (!Q.Clear && !Q.Model) { const Form& O = Forms[Q.Shape][1]; Items(FlowBuf, Q.From), glDrawElementsInstanced(GL_TRIANGLES, O.Count, GL_UNSIGNED_SHORT, (void*)(intptr_t(O.From) * 2), Q.Count), ++Stats.ShadowDraws; } Models(G, false, &PartShadeP);
            std::vector<Patch*> Land; for (Patch* P : G.Ground.Shown) if (P->Land && See.Sees(P->Low, P->High)) Land.push_back(P); Use(LandShadeP), glUniformMatrix4fv(At(LandShadeP, "Sun"), 1, 0, M.M), Ground(Land, LandShadeP, true);
        }
        glDisable(GL_SCISSOR_TEST), glDisable(GL_POLYGON_OFFSET_FILL); Now.Shade0 = ShadeUsed[0], Now.Shade1 = ShadeUsed[1];
    }

    // ---------- Интерфейс ----------
    struct Tile { float Box[4], Uv[4]; uint32_t Tint; float Look[3]; float Clip[4], Mid[2]; }; static_assert(sizeof(Tile) == 72);
    void Letter(Game& G, Interface& U) { // Буквы и прямоугольники - в видеопамять, если поменялись
        Letters& L = G.Assets.Text; if (L.Pixels.empty()) L.Reset(); if (LetterVersion != L.Version) { glBindTexture(GL_TEXTURE_2D, LetterTex), glPixelStorei(GL_UNPACK_ALIGNMENT, 1), glTexImage2D(GL_TEXTURE_2D, 0, GL_R8, Letters::Side, Letters::Side, 0, GL_RED, GL_UNSIGNED_BYTE, L.Pixels.data()), LetterVersion = L.Version; }
        if (GuiSent == U.Version) return; GuiSent = U.Version; std::vector<Tile> T; for (auto& Q : U.Quads) T.push_back({{Q.At.X, Q.At.Y, Q.At.W, Q.At.H}, {Q.U0, Q.V0, Q.U1, Q.V1}, Q.Tint, {Q.Round, Q.Rim, Q.Turn}, {Q.Clip.X, Q.Clip.Y, Q.Clip.W, Q.Clip.H}, {Q.Mid.X, Q.Mid.Y}}); Upload(GuiBuf, T);
    }
    void Quads(Game& G, Interface& U, int From, int Count, float Scale0) {
        glBindVertexArray(GuiVao), glBindBuffer(GL_ARRAY_BUFFER, GuiBuf); for (int I = From, E = From + Count; I < E;) { int S = U.Quads[I].Skin, J = I; while (J < E && U.Quads[J].Skin == S) ++J; glBindTexture(GL_TEXTURE_2D, S ? Picture(G, S) : LetterTex), glUniform4f(At(GuiP, "Mode"), S ? 1.f : 0.f, Scale0, 0, 0); char* B = (char*)(intptr_t(I) * 72); glVertexAttribPointer(0, 4, GL_FLOAT, 0, 72, B), glVertexAttribPointer(1, 4, GL_FLOAT, 0, 72, B + 16), glVertexAttribPointer(2, 4, GL_UNSIGNED_BYTE, 1, 72, B + 32), glVertexAttribPointer(3, 3, GL_FLOAT, 0, 72, B + 36), glVertexAttribPointer(4, 4, GL_FLOAT, 0, 72, B + 48), glVertexAttribPointer(5, 2, GL_FLOAT, 0, 72, B + 64), glDrawArraysInstanced(GL_TRIANGLE_STRIP, 0, 4, J - I), ++Stats.Draws, I = J; }
    }
    void Flat(Game& G, Interface& U, int W, int H) { Letter(G, U); if (!U.Flat) return; Use(GuiP), glUniform4f(At(GuiP, "Area"), U.Scale / W, U.Scale / H, 0, 0), glUniform4f(At(GuiP, "Shift"), 0, 0, 0, 1), Quads(G, U, 0, U.Flat, U.Scale); }
    void Signs(Game& G, Interface& U, const Mat4& V, const Frame& Eye, const Mat3& Axes, int W, int H, bool Top) { // Таблички над объектами
        if (U.Boards.empty()) return; Letter(G, U), Use(GuiP); for (auto& B : U.Boards) { if (B.What->OnTop != Top || !B.Count) continue; Instance* A = B.What->Adornee ? B.What->Adornee.Get() : B.What->Parent(); if (!A || !(A->IsA("BasePart") || A->IsA("Model"))) continue; Vec3 P = Game::Pivot(*A).Position, O = B.What->Offset; P += Axes.A * O.X + Vec3{0, O.Y, 0} + Axes.C * O.Z; if (Length(P - Eye.Position) > B.What->Far) continue; float C[4]; V.Apply(P, C); if (C[3] < .5f) continue; float X = C[0] / C[3], Y = C[1] / C[3], Z = C[2] / C[3]; if (std::fabs(X) > 1.5f || std::fabs(Y) > 1.5f) continue;
            float Sx = U.Scale / W, Sy = U.Scale / H; glUniform4f(At(GuiP, "Area"), Sx, Sy, 0, 0), glUniform4f(At(GuiP, "Shift"), X * .5f + .5f - B.Size.X * Sx / 2, .5f - Y * .5f - B.Size.Y * Sy / 2, Z, 1), Quads(G, U, B.From, B.Count, U.Scale); }
    }
};

} // namespace Frozen
