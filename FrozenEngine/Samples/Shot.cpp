// Снимок мира без окна. Рисует через EGL, а если его нет или задана переменная FrozenSoft - на процессоре: FrozenShot [папка] [файл.png] [секунд] [ширина] [высота] [сервер или -] [команда на Luau]
#include "../Source/Image.hpp"
#include "Frozen.hpp"
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <iterator>
#include <thread>
#include <tuple>
using namespace Frozen;

static std::string File(const std::string& Path) { std::ifstream F(Path, std::ios::binary); return {std::istreambuf_iterator<char>(F), {}}; }

int main(int Count, char** Args) {
    std::string Folder = Count > 1 ? Args[1] : "Samples/World", Out = Count > 2 ? Args[2] : "Shot.png", Server = Count > 6 && std::string(Args[6]) != "-" ? Args[6] : ""; float Time = Count > 3 ? (float)std::atof(Args[3]) : 3; int W = Count > 4 ? std::atoi(Args[4]) : 1280, H = Count > 5 ? std::atoi(Args[5]) : 720;
    auto Bare = (PFNEGLGETPLATFORMDISPLAYEXTPROC)eglGetProcAddress("eglGetPlatformDisplayEXT"); EGLDisplay D = Bare ? Bare(EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, nullptr) : eglGetDisplay(EGL_DEFAULT_DISPLAY); EGLConfig C{}; EGLint N = 0, Want[] = {EGL_RENDERABLE_TYPE, 0x40, EGL_SURFACE_TYPE, 0, EGL_NONE}, Three[] = {EGL_CONTEXT_CLIENT_VERSION, 3, EGL_NONE};
    const bool Soft = std::getenv("FrozenSoft") || !eglInitialize(D, nullptr, nullptr); GLuint Fbo = 0; if (!Soft) { eglBindAPI(EGL_OPENGL_ES_API), eglChooseConfig(D, Want, &C, 1, &N); EGLContext Ctx = eglCreateContext(D, N ? C : EGL_NO_CONFIG_KHR, nullptr, Three); if (!Ctx || !eglMakeCurrent(D, nullptr, nullptr, Ctx)) return std::fprintf(stderr, "Нет OpenGL ES 3.0\n"), 1;
    GLuint Tint, Deep; glGenFramebuffers(1, &Fbo), glGenRenderbuffers(1, &Tint), glGenRenderbuffers(1, &Deep), glBindFramebuffer(GL_FRAMEBUFFER, Fbo); for (auto [R, F, A] : {std::tuple<GLuint, GLenum, GLenum>{Tint, GL_RGBA8, GL_COLOR_ATTACHMENT0}, {Deep, GL_DEPTH_COMPONENT24, GL_DEPTH_ATTACHMENT}}) glBindRenderbuffer(GL_RENDERBUFFER, R), glRenderbufferStorage(GL_RENDERBUFFER, F, W, H), glFramebufferRenderbuffer(GL_FRAMEBUFFER, A, GL_RENDERBUFFER, R); }
    Settings Q; Q.Kind = Server.empty() ? Mode::Offline : Mode::Client; Engine E(Q); E.OnRequest = [&](const std::string& Name) { if (std::string F = File(Folder + "/" + Name); !F.empty()) E.Provide(Name, F.data(), F.size()); };
    if (Server.empty()) { if (!E.Run(File(Folder + "/World.luau"), "World")) return 1; auto L = E.Create("LocalScript"); L->Set("Source", File(Folder + "/Interface.luau")), L->Set("Parent", Ref<Instance>(E.Service("StarterPlayer"))), E.Join(1, "Игрок"); }
    else if (E.OnJoined = [](bool Ok, const std::string& Why) { std::printf("Вход: %s %s\n", Ok ? "да" : "нет", Why.c_str()); }; !E.Dial(Server, 7777, "Гость", 2)) return 1;
    if (Count > 7) E.Run(Args[7]); auto Last = std::chrono::steady_clock::now(); for (float T = 0; T < Time; T += 1 / 60.f) { E.Step(1 / 60.f); if (!Soft) E.Draw(W, H, 1 / 60.f, Fbo); if (!Server.empty()) std::this_thread::sleep_until(Last += std::chrono::microseconds(16667)); }
    std::vector<uint8_t> P(size_t(W) * H * 4), F(P.size()); if (Soft) E.Snapshot(W, H, F.data()); else { glBindFramebuffer(GL_FRAMEBUFFER, Fbo), glReadPixels(0, 0, W, H, GL_RGBA, GL_UNSIGNED_BYTE, P.data()); for (int Y = 0; Y < H; ++Y) std::copy_n(&P[size_t(H - 1 - Y) * W * 4], W * 4, &F[size_t(Y) * W * 4]); for (size_t I = 3; I < F.size(); I += 4) F[I] = 255; }
    Image I; I.Width = W, I.Height = H, I.Data = std::move(F); auto Png = I.ToPng(); std::ofstream(Out, std::ios::binary).write((const char*)Png.data(), (std::streamsize)Png.size()); auto U = E.Report(); std::printf("физика %.2f мс, скрипты %.2f, кадр %.2f, вызовов %d, частей %d из %d, треугольников %d, память: мир %.1f рельеф %.1f сетки %.1f узлы %.1f скрипты %.1f МБ, видео %.1f МБ\n", U.Physics, U.Scripts, U.Render, U.Draws, U.PartsShown, U.Parts, U.Triangles, U.WorldBytes / 1048576., U.TerrainBytes / 1048576., U.SurfaceBytes / 1048576., U.ObjectBytes / 1048576., U.ScriptBytes / 1048576., U.VideoBytes / 1048576.);
}
