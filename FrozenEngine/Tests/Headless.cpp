// Проверки режима без картинки через интерфейс приложения. Запуск: TestHeadless [папка с примером]
#include "Frozen.hpp"
#include <cstdio>
#include <fstream>
#include <iterator>
#include <set>
using namespace Frozen;

static int Bad = 0;
static void Check(bool Ok, const char* Name) { std::printf("%s %s\n", Ok ? "OK   " : "СБОЙ ", Name); if (!Ok) ++Bad; }
static std::string File(const std::string& Path) { std::ifstream F(Path, std::ios::binary); return {std::istreambuf_iterator<char>(F), {}}; }

int main(int Count, char** Args) {
    const std::string Folder = Count > 1 ? Args[1] : "Samples/World"; std::multiset<std::string> Asked;
    auto Serve = [&](Engine& E) { E.OnRequest = [&](const std::string& Name) { Asked.insert(Name); if (std::string D = File(Folder + "/" + Name); !D.empty()) E.Provide(Name, D.data(), D.size()); }; };
    auto Build = [&](Engine& E) { // Пол, стопка кубов, дерево-модель, картинка в интерфейсе, персонаж
        E.FillBlock(Frame{{0, -8, 0}, {}}, {128, 16, 128}, Material::Grass);
        for (int I = 0; I < 40; ++I) { auto B = E.Create("Part", E.Workspace()); B->Set("Size", Vec3{2, 2, 2}); B->Set("Position", Vec3{float(I % 3) * .3f, 4.f + I * 2.5f, float(I % 5) * .2f}); }
        auto Tree = E.Create("MeshPart", E.Workspace()); Tree->Name = "Tree"; Tree->Set("Anchored", true); Tree->Set("Size", Vec3{8, 12, 8}); Tree->Set("Position", Vec3{20, 6, 0}); Tree->Set("MeshId", std::string("Tree.glb"));
        auto Screen = E.Create("ScreenGui", E.Service("StarterGui")); auto Logo = E.Create("ImageLabel", Screen.Get()); Logo->Set("Image", std::string("Logo.png")); E.Join(1, "Бот");
    };
    auto Where = [](Engine& E) { std::vector<float> Out; for (auto& C : E.Workspace()->Children()) if (C->IsA("BasePart")) { Value V = C->Get("Position"); if (auto* P = std::get_if<Vec3>(&V)) Out.insert(Out.end(), {P->X, P->Y, P->Z}); } return Out; };

    Settings Blind; Blind.Headless = true; Blind.Threads = 1; Engine A(Blind); Serve(A); Build(A);
    Check(A.Headless(), "Settings::Headless включает режим"); Check(Asked.count("Logo.png") == 0 && Asked.count("Tree.glb") == 1, "Картинки не просят, модель для столкновений просят");
    A.Advance(4); Usage U = A.Report(); std::vector<uint8_t> Pixels(64 * 64 * 4, 7);
    Check(!A.Draw(64, 64, 1 / 60.f) && !A.Snapshot(64, 64, Pixels.data()) && Pixels[0] == 0 && Pixels.back() == 0, "Картинки нет: Draw и Snapshot возвращают false");
    Check(U.RenderBytes == 0 && U.VideoBytes == 0 && U.Render == 0 && U.SurfaceBytes < 1024, "Ни видеопамяти, ни сеток рельефа");
    Check(!A.LocalPlayer()->Find("PlayerGui")->Find("TouchControls"), "Кнопок на экране нет");
    Hit H; Check(A.RayCast({20, 40, 0}, {0, -60, 0}, H) && H.What && H.What->Name == "Tree", "Луч по форме модели попадает: физика её видит");
    { auto Now = Where(A); bool Ok = !Now.empty(); for (size_t I = 1; I < Now.size(); I += 3) Ok = Ok && Now[I] > -1 && Now[I] < 90; Check(Ok, "Кубы упали на рельеф и не провалились"); }

    Settings Seen; Seen.Threads = 1; Engine B(Seen); Serve(B); Build(B); B.Advance(4);
    Check(Where(A) == Where(B), "Мир считается точно так же, как с картинкой");
    if (B.Headless()) { B.SetHeadless(false); Check(B.Headless() && !B.Draw(64, 64, 1 / 60.f), "Сборка без графики: картинку включить нельзя"); }
    else {
        const Usage With = B.Report();
        std::printf("      объекты и модели: с картинкой %zu КБ, без неё %zu КБ\n", With.ContentBytes >> 10, A.Report().ContentBytes >> 10);
            std::printf("      объекты и модели: с картинкой %zu КБ, без неё %zu КБ\n", With.ContentBytes >> 10, A.Report().ContentBytes >> 10);
        Check(A.Report().ContentBytes * 2 < With.ContentBytes, "Без картинки модели и картинки занимают меньше половины");

        Asked.clear(); A.SetHeadless(false); Check(!A.Headless() && Asked.count("Logo.png") == 1 && Asked.count("Tree.glb") == 1, "Включили картинку: файлы запрошены заново");
        std::vector<uint8_t> Frame1(320 * 180 * 4, 0); Check(A.Snapshot(320, 180, Frame1.data()) && Frame1[3] == 255, "Кадр на процессоре появился");
        A.SetHeadless(true); Check(A.Report().ContentBytes * 2 < With.ContentBytes, "Выключили: память отдана"); A.Advance(1); A.SetHeadless(false); A.SetHeadless(false); Check(A.Snapshot(320, 180, Frame1.data()), "Повторные переключения");
    }

    Settings S; S.Kind = Mode::Server; Engine Server(S); Check(Server.Headless(), "Сервер по умолчанию без картинки");
    Server.Run("task.spawn(function() while true do task.wait(1) print('тик') end end)"); int Ticks = 0; Server.OnPrint = [&](const std::string& T, int) { Ticks += T == "тик"; };
    Server.Advance(10.5f); Check(Ticks == 10, "Advance: 10 секунд мира сразу, скрипты видят это время");
    int Steps = 0; float Total = 0; Server.Loop(200, [&](float Dt) { Total += Dt; return ++Steps < 40; }); Check(Steps == 40 && Total > .17f && Total < .6f, "Loop держит темп и останавливается по просьбе");
    return Bad ? 1 : 0;
}
