#include "World.hpp"
#include <chrono>
#include <cstdio>
#include <string>
using namespace Frozen;

static int Failed = 0;
static void Check(bool Ok, const char* Name) { std::printf("%s  %s\n", Ok ? "OK  " : "FAIL", Name), Failed += !Ok; }
static void Run(World& W, float Seconds) { for (int I = 0; I < Seconds * 60; ++I) W.Step(1 / 60.f); }
static World Floor() { World W; W.Add({.Kind = Shape::Plane, .Position = {0, -.05f, 0}, .Size = {60, 1, 60}, .Slipperiness = .2f, .Anchored = true}); return W; }
static double Milliseconds() { return std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now().time_since_epoch()).count(); }

int main() {
    for (int K = 0; K < 9; ++K) { // Каждая форма падает, ложится на пол и засыпает
        World W = Floor(); int Id = W.Add({.Kind = Shape(K), .Position = {0, 3, 0}, .Rotation = Quat::FromAxis({1, 2, 3}, .7f)}); Run(W, 12);
        Check(std::fabs(W[Id].Low.Y) < .02f && W[Id].Asleep, ("Форма " + std::to_string(K) + " лежит на полу и спит, низ на Y=" + std::to_string(W[Id].Low.Y)).c_str());
    }
    { // Гравитация Roblox в двадцать раз сильнее земной относительно размеров: стопкам и плавающим телам труднее
        World W; W.GravityForce = {0, -196.2f, 0}, W.Unit = 3; Properties F; F.Size = {100, 10, 100}, F.Position = {0, -5, 0}, F.Anchored = true, W.Add(F); std::vector<int> Up, Heap; float Off = 0;
        for (int I = 0; I < 14; ++I) Up.push_back(W.Add({.Position = {-20, 1 + I * 2.f, 0}, .Size = {2, 2, 2}, .Density = .6f})); for (int I = 0; I < 500; ++I) Heap.push_back(W.Add({.Position = {I % 8 * 2.05f, 1 + I / 64 * 2.02f, I / 8 % 8 * 2.05f}, .Size = {2, 2, 2}, .Density = .6f})); Run(W, 8);
        for (int I = 0; I < 14; ++I) Off = std::max(Off, Length(W[Up[I]].Position - Vec3{-20, 1 + I * 2.f, 0})); Check(Off < .5f && W[Up[13]].Asleep, "Столб из 14 кубов стоит и спит"); Off = 0; for (int I = 0; I < 500; ++I) Off = std::max(Off, Length(W[Heap[I]].Position - Vec3{I % 8 * 2.05f, 1 + I / 64 * 2.f, I / 8 % 8 * 2.05f})); Check(Off < .5f && W[Heap[499]].Asleep, "Гора из 500 кубов стоит и спит");
        World Q; Q.GravityForce = {0, -196.2f, 0}, Q.Unit = 3, Q.Ground.Fill(Shape::Box, {{0, -20, 0}, {}}, {80, 40, 80}, Material::Water); int A = Q.Add({.Position = {0, 3, 0}, .Size = {2, 2, 2}, .Density = .5f}), B = Q.Add({.Position = {20, 3, 0}, .Size = {10, 1, 8}, .Density = .5f}); Run(Q, 10); Check(Q[A].Asleep && Q[B].Asleep && std::fabs(Q[A].Position.Y) < .5f && std::fabs(Q[B].Position.Y) < .5f, "Плавающие тела держатся на поверхности и засыпают");
    }
    bool Solid = true;
    for (int A = 0; A < 9; ++A) for (int B = 0; B < 9; ++B) { // Все пары форм: верхний не должен провалиться сквозь закреплённый нижний
        World W; float Deep = 0; bool Inside = false;
        int Low = W.Add({.Kind = Shape(A), .Size = {2, 2, 2}, .Anchored = true}), Top = W.Add({.Kind = Shape(B), .Position = {.05f, 2, .03f}, .Size = {.8f, .8f, .8f}, .Velocity = {0, -15, 0}});
        for (int I = 0; I < 240 && W.Ids().size() > 1; ++I) { W.Step(1 / 60.f); for (auto& M : W.Touches()) for (int C = 0; C < M.Count; ++C) Deep = std::min(Deep, M.C[C].Gap); Inside |= W[Low].Contains(W[Top].Center()); }
        if (Inside || Deep < -.1f) std::printf("      пара %d-%d: кратковременное проникновение %.2f\n", A, B, -Deep);
        if (Inside || Deep < -.2f) Solid = false;
    }
    Check(Solid, "Все 81 сочетание форм сталкиваются без проваливания");
    { World W; int Id = W.Add({.Position = {0, 10, 0}}); Run(W, 1); Check(std::fabs(W[Id].Position.Y - (10 - 4.905f)) < .1f, "Свободное падение: за 1 с около 4.9 м"); }
    {
        World W = Floor(); int Id = W.Add({.Position = {0, 5, 0}, .Gravity = false}); Run(W, 2); Check(W[Id].Position.Y == 5, "Gravity = false: объект висит");
        W.Push(Id, {2, 0, 0}, W[Id].Position); Run(W, 1); Check(std::fabs(W[Id].Position.X - 2) < .05f, "Gravity = false: но толкнуть его можно");
        W.Change(Id, [](Properties& P) { P.Gravity = true; }); Run(W, 4); Check(W[Id].Position.Y < .55f, "Гравитацию можно включить на лету");
    }
    {
        World W = Floor(); int Id = W.Add({.Position = {0, 5, 0}, .Anchored = true}); W.Add({.Kind = Shape::Sphere, .Position = {-4, 5, 0}, .Velocity = {30, 0, 0}, .Density = 50, .Gravity = false});
        W.Push(Id, {1e5f, 0, 0}, {0, 5.4f, 0}); Run(W, 2); Check(W[Id].Position == Vec3{0, 5, 0} && W[Id].Rotation.W == 1, "Anchored: ни удар, ни импульс, ни гравитация не сдвигают");
    }
    {
        float Way[3], Slip[3] = {0, .5f, 1};
        for (int I = 0; I < 3; ++I) { World W = Floor(); int Id = W.Add({.Position = {0, .5f, 0}, .Velocity = {5, 0, 0}, .Slipperiness = Slip[I]}); Run(W, 3); Way[I] = W[Id].Position.X; }
        std::printf("      путь при скользкости 0 / 0.5 / 1: %.2f / %.2f / %.2f м\n", Way[0], Way[1], Way[2]);
        Check(Way[0] < Way[1] && Way[1] < Way[2] && std::fabs(Way[2] - 15) < .1f, "Slipperiness: 0 тормозит, 1 скользит без потерь");
    }
    {
        World W = Floor(); int Top = 0, Low = 0; for (int I = 0; I < 12; ++I) { Top = W.Add({.Position = {0, .5f + I, 0}}); if (!I) Low = Top; }
        Run(W, 10); Check(W[Top].Position.Y > 11.4f && std::fabs(W[Top].Position.X) < .05f && W[Top].Asleep, "Башня из 12 кубов стоит и засыпает");
        W.Remove(Low); Run(W, 2); Check(W[Top].Position.Y < 11, "Убрали нижний куб - башня просела");
    }
    { World W = Floor(); int Id = W.Add({.Kind = Shape::Sphere, .Position = {0, 5, 0}, .Size = {.3f, 1, 1}, .Velocity = {0, -90, 0}}); Run(W, 3); Check(W[Id].Position.Y > .1f, "Быстрый шар (90 м/с) не пролетает сквозь тонкую плоскость"); }
    {
        World W = Floor(); int Id = W.Add({.Kind = Shape::Sphere, .Position = {0, 3, 0}, .Bounce = .8f}); float Peak = 0;
        for (int I = 0; I < 120; ++I) { W.Step(1 / 60.f); if (I > 50) Peak = std::max(Peak, W[Id].Position.Y); }
        Check(Peak > 1.7f && Peak < 2.4f, "Bounce: мяч отскакивает и не набирает энергию");
    }
    { // Дождь из разных тел: прошлые импульсы не должны никого подбрасывать
        World W = Floor(); float Up = 0;
        for (int I = 0; I < 900; ++I) W.Add({.Kind = Shape(I % 9), .Position = {(I % 10) * 1.1f - 5, 1.f + I / 100 * 1.3f, (I / 10 % 10) * 1.1f - 5}, .Rotation = Quat::FromAxis({1, 2, 3}, I * .7f)});
        for (int I = 0; I < 240; ++I) { W.Step(1 / 60.f); if (I > 30) for (int K : W.Ids()) Up = std::max(Up, W[K].Velocity.Y); }
        std::printf("      самая большая скорость вверх: %.1f м/с\n", Up); Check(Up < 7, "900 тел падают кучей, и никого не выстреливает");
    }
    { // Луч в большом мире против перебора: каждое тело в собственном мире
        World W = Floor(); std::vector<World> Each; bool Same = true; int Hits = 0;
        for (int I = 0; I < 300; ++I) W.Add({.Kind = Shape(I % 9), .Position = {(I % 15) * 2.f - 14, 1.f + I / 100 * 2, (I / 15 % 20) * 2.f - 20}, .Rotation = Quat::FromAxis({1, 2, 3}, I * .7f), .Anchored = I % 3 == 0});
        Run(W, .5f); for (int I : W.Ids()) { Properties P = W[I]; P.Anchored = true; Each.emplace_back().Add(P); }
        for (int I = 0; I < 400; ++I) {
            Vec3 From{std::sin(I * 1.7f) * 20, 1 + I % 9 * .5f, std::cos(I * 2.3f) * 24}, Dir = Normalize(Vec3{std::sin(I * 3.1f), std::sin(I * .9f) * .3f, std::cos(I * 1.3f)}); float A = 60, B = 60;
            Hits += W.RayCast(From, Dir, A) >= 0; for (auto& E : Each) E.RayCast(From, Dir, B);
            Same &= std::fabs(A - B) < 1e-3f;
        }
        Check(Same && Hits > 100, "Лучи по дереву находят то же, что перебор всех тел");
    }
    { // Спящие группы независимы: будим одну - вторая спит
        World W = Floor(); int A[5], B[5]; for (int I = 0; I < 5; ++I) A[I] = W.Add({.Position = {-6, .5f + I, 0}}), B[I] = W.Add({.Position = {6, .5f + I, 0}});
        Run(W, 4); bool Slept = W[A[4]].Asleep && W[B[4]].Asleep;
        W.Add({.Kind = Shape::Sphere, .Position = {-12, 2.5f, 0}, .Velocity = {14, 0, 0}, .Density = 5, .Gravity = false}); Run(W, .7f);
        Check(Slept && !W[A[2]].Asleep && W[B[2]].Asleep && W[B[4]].Asleep, "Удар будит только ту башню, в которую попал");
        int Wall = W.Add({.Position = {6, 1.5f, 5}, .Size = {1, 3, 1}, .Anchored = true}); W.Change(Wall, [](Properties& P) { P.Position.Z = .9f; }); Run(W, .5f);
        Check(W[B[1]].Position.Z < -.05f, "Закреплённая стена, вдвинутая в спящую башню, сдвигает её");
    }

    // ---------- Сборки ----------
    { // Гантель: два шара на стержне вращаются вокруг общего центра масс
        World W; W.GravityForce = {}; int A = W.Add({.Kind = Shape::Sphere, .Position = {-3, 0, 0}, .Size = {2, 2, 2}, .Density = 3}), B = W.Add({.Position = {0, 0, 0}, .Size = {5, .2f, .2f}, .Density = .01f}), C = W.Add({.Kind = Shape::Sphere, .Position = {3, 0, 0}, .Size = {2, 2, 2}});
        W.Weld(A, B), W.Weld(B, C); W.Regroup(); Vec3 Mid = W[A].Center(); float Far = Length(W[A].Position - W[C].Position);
        Check(std::fabs(Mid.X + 1.5f) < .01f, "Сборка: центр масс делит гантель по массам"); W.SetVelocity(B, {1, 0, 0}, {0, 0, 2}); Run(W, 1);
        Check(std::fabs(Length(W[A].Position - W[C].Position) - Far) < 1e-3f, "Сборка жёсткая"); Vec3 Now = W[B].Center();
        Check(Length(Now - Mid - Vec3{1, 0, 0}) < .02f && std::fabs(W[A].Position.Y - W[C].Position.Y) > 3, "Сборка летит прямо и вращается вокруг центра масс");
        W.Unweld(B, C), W.Regroup(); Vec3 V = W[C].Velocity, U = W[A].Velocity; Check(Length(V - U) > 3 && W[C].Host == C, "Разрыв сварки: части разлетаются по касательной");
    }
    { // Стол на четырёх ножках стоит, груз на краю опрокидывает лёгкий стол
        World W = Floor(); int Top = W.Add({.Position = {0, 2.1f, 0}, .Size = {4, .2f, 4}}); for (int I = 0; I < 4; ++I) W.Weld(Top, W.Add({.Position = {I & 1 ? 1.8f : -1.8f, 1, I & 2 ? 1.8f : -1.8f}, .Size = {.2f, 2, .2f}}));
        Run(W, 3); Check(W[Top].Asleep && std::fabs(W[Top].Position.Y - 2.1f) < .01f, "Стол из 5 частей стоит и засыпает");
        int Load = W.Add({.Position = {.9f, 3, .9f}}); Run(W, 3); Check(W[Load].Position.Y > 2.6f && W[Load].Asleep, "Груз лежит на столе");
        int Leg = 0; for (int I : *W.PartsOf(Top)) if (W[I].Position.X > 1 && W[I].Position.Z > 1 && I != Top) Leg = I;
        W.Unweld(Top, Leg), W.Remove(Leg); Run(W, 3); Check(W[Top].Position.Y < 1.9f, "Без ножки стол падает");
    }
    { // Закреплённая часть держит всю сборку
        World W = Floor(); int A = W.Add({.Position = {0, 5, 0}, .Anchored = true}), B = W.Add({.Position = {1, 5, 0}}), C = W.Add({.Position = {2, 5, 0}}); W.Weld(A, B), W.Weld(B, C); Run(W, 1);
        Check(W[C].Position.Y == 5, "Закреплённая часть держит сборку"); W.MoveTo(A, {{0, 7, 0}, Quat::FromAxis({0, 1, 0}, 1.5707963f)}); Check(Length(W[C].Position - Vec3{0, 7, -2}) < 1e-3f, "Закреплённая сборка переставляется целиком");
        W.Change(A, [](Properties& P) { P.Anchored = false; }); Run(W, 3); Check(W[C].Position.Y < 1 && W[A].Host == W[C].Host, "Сняли закрепление - упала вся сборка");
    }
    { // Одна и та же балка целиком и из 10 частей падает одинаково
        World W = Floor(), Q = Floor(); int A = W.Add({.Position = {0, 4, 0}, .Size = {10, 1, 1}, .Rotation = Quat::FromAxis({0, 0, 1}, .4f)}), B = 0, Last = 0; Frame F{{0, 4, 0}, Quat::FromAxis({0, 0, 1}, .4f)};
        for (int I = 0; I < 10; ++I) { Frame P = F * Frame{{I - 4.5f, 0, 0}, {}}; int K = Q.Add({.Position = P.Position, .Rotation = P.Rotation}); if (Last) Q.Weld(Last, K); if (I == 5) B = K; Last = K; }
        float Worst = 0; for (int I = 0; I < 90; ++I) W.Step(1 / 60.f), Q.Step(1 / 60.f), Worst = std::max(Worst, Length(W[A].Center() - Q[B].Center())); std::printf("      наибольшее расхождение цельной и составной балки: %.3f\n", Worst); Check(Worst < .15f, "Составная балка ведёт себя как цельная");
    }

    // ---------- Скопления ----------
    { // Стая, летящая вместе, не должна создавать лишних пар и рассыпаться
        World W; W.GravityForce = {}; std::vector<int> Ids; for (int I = 0; I < 1000; ++I) Ids.push_back(W.Add({.Position = Vec3{float(I % 10), float(I / 10 % 10), float(I / 100)} * 1.05f, .Velocity = {150, 20, -60}}));
        int Most = 0; double T = Milliseconds(); for (int I = 0; I < 60; ++I) W.Step(1 / 60.f), Most = std::max(Most, (int)W.Touches().size()); T = Milliseconds() - T;
        float Off = 0; for (int I = 0; I < 1000; ++I) Off = std::max(Off, Length(W[Ids[I]].Position - W[Ids[0]].Position - Vec3{float(I % 10), float(I / 10 % 10), float(I / 100)} * 1.05f));
        std::printf("      1000 кубов рядом на скорости 163 м/с: пар в памяти %d, %.2f мс на шаг, сдвиг относительно соседей %.4f\n", Most, T / 60, Off); Check(Most < 3000 && Off < .05f, "Быстрая стая летит как единое целое");
    }
    { // Быстрые встречные тела не пролетают друг сквозь друга
        World W; W.GravityForce = {}; int A = W.Add({.Position = {-20, 0, 0}, .Velocity = {200, 0, 0}, .Bounce = 1}), B = W.Add({.Position = {20, .1f, 0}, .Velocity = {-200, 0, 0}, .Bounce = 1}); Run(W, 1);
        Check(W[A].Position.X < 0 && W[B].Position.X > 0, "Встречные кубы на 200 м/с сталкиваются");
    }
    { // Много тел в одной точке
        World W = Floor(); W.KillHeight = -50; for (int I = 0; I < 1500; ++I) W.Add({.Kind = I % 3 ? Shape::Box : Shape::Sphere, .Position = {std::sin(I * 1.3f) * .02f, 3 + std::sin(I * 2.1f) * .02f, std::sin(I * 3.7f) * .02f}});
        int Most = 0; float Fast = 0; double T = Milliseconds(); for (int I = 0; I < 120; ++I) { W.Step(1 / 60.f), Most = std::max(Most, (int)W.Touches().size()); for (int K : W.Ids()) Fast = std::max(Fast, Length(W[K].Velocity)); } T = Milliseconds() - T;
        bool Fine = true; for (int K : W.Ids()) Fine &= std::isfinite(W[K].Position.X) && std::fabs(W[K].Position.X) < 100; Run(W, 8); int Under = 0; for (int K : W.Ids()) Under += W[K].Position.Y < -.1f && std::max(std::fabs(W[K].Position.X), std::fabs(W[K].Position.Z)) < 29.5f; int Left = (int)W.Ids().size();
        std::printf("      1500 тел в одной точке: пар до %d, %.2f мс на шаг, наибольшая скорость %.0f, продавлено сквозь пол %d из %d\n", Most, T / 120, Fast, Under, Left); Check(Fine && Most < 40000 && Under < 15 && Fast < 60, "1500 вложенных тел расходятся без взрыва");
    }
    { // Сборка из 2000 частей летит и бьётся
        World W = Floor(); std::vector<int> P; for (int I = 0; I < 2000; ++I) { P.push_back(W.Add({.Position = Vec3{float(I % 20), 8.f + I / 400, float(I / 20 % 20)} - Vec3{9.5f, 0, 9.5f}})); if (I) W.Weld(P[I - (I % 20 ? 1 : I % 400 ? 20 : 400)], P[I]); }
        W.Regroup(); W.SetVelocity(P[0], {5, 0, 0}, {.2f, .1f, 0}); double T = Milliseconds(); Run(W, .5f); T = Milliseconds() - T; double U = Milliseconds(); Run(W, 5); U = Milliseconds() - U;
        std::printf("      сборка из 2000 кубов: полёт %.3f мс на шаг, удар и остановка %.3f мс\n", T / 30, U / 300); Check(W.PartsOf(P[0])->size() == 2000 && W[P[0]].Low.Y > -.1f && Length(W[P[0]].Velocity) < 1, "Сборка из 2000 частей падает на пол и лежит");
    }

    // ---------- Группы столкновений, события, транспортёр ----------
    {
        World W = Floor(); W.Filter[1] &= ~(1u << 2), W.Filter[2] &= ~(1u << 1); int A = W.Add({.Position = {0, .5f, 0}, .Team = 1, .Anchored = true}), B = W.Add({.Position = {0, 4, 0}, .Team = 2}), C = W.Add({.Position = {.1f, 6, 0}}); Run(W, 3);
        Check(W[B].Position.Y < .6f && W[C].Position.Y > 1.3f && W[A].Position.Y == .5f, "Группы 1 и 2 проходят друг сквозь друга, остальные сталкиваются");
        World Q = Floor(); int G = Q.Add({.Position = {0, 2, 0}, .Size = {2, 2, 2}, .Anchored = true, .Collide = false, .Touch = true}), D = Q.Add({.Position = {0, 6, 0}}); int In = 0, Out = 0; bool Right = true;
        for (int I = 0; I < 180; ++I) { Q.Step(1 / 60.f); for (auto& E : Q.Events) (E.Begin ? In : Out)++, Right &= E.A == G && E.B == D; } Check(In == 1 && Out == 0 && Right && Q[D].Position.Y < .6f, "Датчик с Collide = false: тело прошло сквозь него, событие одно");
        Q.MoveTo(D, {{9, .5f, 0}, {}}); for (int I = 0; I < 5; ++I) { Q.Step(1 / 60.f); for (auto& E : Q.Events) (E.Begin ? In : Out)++; } Check(In == 1 && Out == 1, "Датчик: событие ухода");
    }
    {
        World W; W.Add({.Position = {0, -.5f, 0}, .Size = {40, 1, 4}, .Velocity = {4, 0, 0}, .Slipperiness = 0, .Anchored = true}); int B = W.Add({.Position = {-10, .5f, 0}}); Run(W, 3);
        std::printf("      на транспортёре со скоростью 4: %.2f м/с, проехал %.2f м\n", W[B].Velocity.X, W[B].Position.X + 10); Check(std::fabs(W[B].Velocity.X - 4) < .05f && W[B].Position.Y > .48f, "Транспортёр: скорость закреплённого тела увозит груз");
    }

    // ---------- Рельеф и вода ----------
    {
        World W; W.GravityForce = {0, -50, 0}, W.Unit = 3; W.Ground.Fill(Shape::Box, {{0, -16, 0}, {}}, {400, 32, 400}, Material::Grass); std::vector<int> Ids; for (int K = 0; K < 9; ++K) Ids.push_back(W.Add({.Kind = Shape(K), .Position = {K * 8.f - 32, 8, 0}, .Size = {3, 3, 3}, .Rotation = Quat::FromAxis({1, 2, 3}, .7f)}));
        Run(W, 12); float Worst = 0; int Slept = 0; for (int I : Ids) Worst = std::max(Worst, std::fabs(W[I].Low.Y)), Slept += W[I].Asleep; std::printf("      на ровном рельефе: наибольшее отклонение низа %.3f, спят %d из 9\n", Worst, Slept); Check(Worst < .08f && Slept == 9, "Все формы лежат на рельефе и засыпают");
        W.Ground.Fill(Shape::Sphere, {{0, 0, 0}, {}}, {30, 30, 30}, Material::Air), W.Disturb({-15, -15, -15}, {15, 15, 15}); Run(W, 3); Check(W[Ids[4]].Position.Y < -9, "Выкопали яму - тела упали на дно");
        int Bullet = W.Add({.Kind = Shape::Sphere, .Position = {60, 60, 0}, .Size = {1, 1, 1}, .Velocity = {0, -600, 0}}); Run(W, 1); Check(W[Bullet].Position.Y > .3f, "Пуля на скорости 600 не проходит сквозь рельеф");
    }
    {
        float Way[2]; Material Kind[2] = {Material::Grass, Material::Ice}; for (int I = 0; I < 2; ++I) { World W; W.GravityForce = {0, -50, 0}, W.Unit = 3; W.Ground.Fill(Shape::Box, {{0, -16, 0}, {}}, {600, 32, 100}, Kind[I]); int B = W.Add({.Position = {-100, 1, 0}, .Size = {2, 2, 2}, .Velocity = {30, 0, 0}}); Run(W, 3); Way[I] = W[B].Position.X + 100; }
        std::printf("      куб проскользил по траве %.1f, по льду %.1f\n", Way[0], Way[1]); Check(Way[1] > Way[0] * 3, "Лёд скользкий, трава нет");
    }
    {
        World W; W.GravityForce = {0, -50, 0}, W.Unit = 3; W.Ground.Fill(Shape::Box, {{0, -40, 0}, {}}, {200, 16, 200}, Material::Sand), W.Ground.Fill(Shape::Box, {{0, -16, 0}, {}}, {200, 32, 200}, Material::Water);
        int Cork = W.Add({.Position = {0, 10, 0}, .Size = {4, 4, 4}, .Density = .5f}), Stone = W.Add({.Position = {20, 10, 0}, .Size = {4, 4, 4}, .Density = 3}), Raft = W.Add({.Position = {-30, 2, 0}, .Size = {12, 1, 12}, .Density = .4f}); W.Weld(Raft, W.Add({.Position = {-30, 5, 0}, .Size = {1, 6, 1}, .Density = .4f})); Run(W, 14);
        std::printf("      пробка на %.2f, камень на %.2f, плот на %.2f\n", W[Cork].Position.Y, W[Stone].Position.Y, W[Raft].Position.Y);
        Check(std::fabs(W[Cork].Position.Y) < 1 && W[Cork].Wet, "Плотность 0.5: тело плавает, погружённое наполовину"); Check(W[Stone].Position.Y < -28, "Плотность 3: камень лежит на дне"); Check(std::fabs(W[Raft].Position.Y) < 1 && W[Raft].Basis.B.Y > .97f, "Плот с мачтой не переворачивается");
    }
    { // Склон: шар катится вниз, куб с хорошим сцеплением стоит
        World W; W.GravityForce = {0, -50, 0}, W.Unit = 3; W.Ground.Edit({-30, -20, -10}, {30, 20, 10}, [](Cell3 C, Voxel&) { return Voxel::Of(Material::Rock, (C.X * .3f - C.Y) + .5f); });
        int Ball = W.Add({.Kind = Shape::Sphere, .Position = {40, 18, 0}, .Size = {3, 3, 3}}), Cube = W.Add({.Position = {40, 15, 15}, .Size = {3, 3, 3}, .Rotation = Quat::FromAxis({0, 0, 1}, std::atan(.3f)), .Slipperiness = 0}); Run(W, .3f); float From = W[Cube].Position.X; Run(W, 1.2f);
        std::printf("      за 1.5 с на склоне 17°: шар сместился на %.1f, куб на %.1f\n", W[Ball].Position.X - 40, W[Cube].Position.X - From); Check(W[Ball].Position.X < 30 && std::fabs(W[Cube].Position.X - From) < .1f && W[Ball].Position.Y > W[Ball].Position.X * .3f, "Склон: шар катится, куб стоит");
    }
    { // Число потоков не должно менять результат
        World W[2]; for (int K = 0; K < 2; ++K) {
            W[K].Threads = K ? 4 : 1, W[K].Ground.Fill(Shape::Box, {{0, -16, 0}, {}}, {200, 32, 200}, Material::Ground), W[K].Ground.Fill(Shape::Sphere, {{10, 0, 0}, {}}, {30, 30, 30}, Material::Rock); int Last = 0;
            for (int I = 0; I < 600; ++I) { int Id = W[K].Add({.Kind = Shape(I % 9), .Position = {I % 10 * 2.2f - 10, 16.f + I / 100 * 2.3f, I / 10 % 10 * 2.2f - 10}, .Size = {2, 2, 2}}); if (I % 7 == 3) W[K].Weld(Last, Id); Last = Id; } Run(W[K], 4); }
        bool Same = true; for (int I : W[0].Ids()) Same &= W[0][I].Position == W[1][I].Position; Check(Same, "Физика совпадает до бита при 1 и 4 потоках: сборки, рельеф, разные формы");
    }
    { // Случайные правки мира на ходу
        World W = Floor(); W.Ground.Fill(Shape::Sphere, {{0, -10, 0}, {}}, {40, 40, 40}, Material::Rock); std::vector<int> Ids; uint32_t R = 7; auto Rand = [&](int N) { R = R * 1664525 + 1013904223; return int((R >> 8) % N); }; bool Fine = true;
        for (int S = 0; S < 1500; ++S) {
            for (int K = 0; K < 4; ++K) { int Op = Rand(9), I = Ids.empty() ? 0 : Ids[Rand((int)Ids.size())], J = Ids.empty() ? 0 : Ids[Rand((int)Ids.size())]; bool Ok = I && W.All()[I].Alive, Two = Ok && J && W.All()[J].Alive;
                if (Op < 3 && Ids.size() < 400) Ids.push_back(W.Add({.Kind = Shape(Rand(9)), .Position = {Rand(20) - 10.f, 12.f + Rand(6), Rand(20) - 10.f}, .Anchored = Rand(12) == 0, .Touch = Rand(5) == 0}));
                else if (Op == 3 && Ok) W.Remove(I), std::erase(Ids, I); else if (Op == 4 && Two) W.Weld(I, J); else if (Op == 5 && Two) W.Unweld(I, J);
                else if (Op == 6 && Ok) W.Change(I, [&](Properties& P) { P.Size = {.5f + Rand(3), .5f + Rand(3), .5f + Rand(3)}, P.Anchored = Rand(4) == 0; }); else if (Op == 7 && Ok) W.MoveTo(I, {{Rand(20) - 10.f, 14.f, Rand(20) - 10.f}, {}}); else if (Op == 8 && Ok) W.Push(I, {Rand(9) - 4.f, 5, 0}, W[I].Position); }
            W.Step(1 / 60.f); for (int F : W.Fallen) std::erase(Ids, F); for (int I : Ids) Fine &= std::isfinite(W[I].Position.X + W[I].Velocity.Y + W[I].Spin.Z);
        }
        Check(Fine && !Ids.empty(), "1500 шагов со случайными правками: без сбоев и бесконечностей");
    }
    std::printf(Failed ? "Провалено: %d\n" : "Все проверки пройдены\n", Failed); return Failed;
}
