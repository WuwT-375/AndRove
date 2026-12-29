// Сервер без картинки: FrozenServer [папка с миром] [порт]
#include "Frozen.hpp"
#include <chrono>
#include <cstdio>
#include <fstream>
#include <iterator>
#include <thread>
using namespace Frozen;

static std::string File(const std::string& Path) { std::ifstream F(Path, std::ios::binary); return {std::istreambuf_iterator<char>(F), {}}; }

int main(int Count, char** Args) {
    std::string Folder = Count > 1 ? Args[1] : "Samples/World"; int Port = Count > 2 ? std::atoi(Args[2]) : 7777; std::string World = File(Folder + "/World.luau"); if (World.empty()) return std::fprintf(stderr, "Нет файла %s/World.luau\n", Folder.c_str()), 1;
    Settings S; S.Kind = Mode::Server; Engine E(S); E.OnAccept = [](int Peer, const std::string& Name, double, const std::string&) { std::printf("Вошёл игрок %d: %s\n", Peer, Name.c_str()); return true; }; // Здесь приложение проверяет, кто это и можно ли ему войти
    E.OnRequest = [&](const std::string& Name) { if (Name.find("..") == Name.npos) if (std::string D = File(Folder + "/" + Name); !D.empty()) E.Provide(Name, D.data(), D.size()); }; // Модели серверу нужны для столкновений
    if (!E.Run(World, "World")) return 1; auto Local = E.Create("LocalScript"); Local->Set("Source", File(Folder + "/Interface.luau")), Local->Set("Parent", Ref<Instance>(E.Service("StarterPlayer")));
    if (!E.Listen(Port)) return std::fprintf(stderr, "Порт %d занят\n", Port), 1; std::printf("Жду игроков на порту %d\n", Port), std::fflush(stdout);
    auto Last = std::chrono::steady_clock::now(); double Said = 0; for (;;) { // 60 шагов в секунду
        auto Now = std::chrono::steady_clock::now(); float Dt = std::chrono::duration<float>(Now - Last).count(); Last = Now; E.Step(Dt); if ((Said += Dt) > 10) { Said = 0; auto U = E.Report(); std::printf("шаг %.2f мс, частей %d (движутся %d), память %.1f МБ\n", U.Whole, U.Parts, U.Awake, (U.WorldBytes + U.TerrainBytes + U.ObjectBytes + U.ScriptBytes + U.NetworkBytes) / 1048576.), std::fflush(stdout); } std::this_thread::sleep_until(Now + std::chrono::microseconds(16600));
    }
}
