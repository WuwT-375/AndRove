#include "Game.hpp"
#include <cstdio>
using namespace Frozen;
static int Failed = 0;
static void Check(bool Ok, const char* Name) { std::printf("%s  %s\n", Ok ? "OK  " : "FAIL", Name), Failed += !Ok; }
static void Run(Game& G, float Seconds) { for (int I = 0; I < Seconds * 60; ++I) G.Simulate(1 / 60.f); }
static Part* Block(Game& G, Vec3 At, Vec3 Size, bool Fixed = false, const char* Class = "Part") { Ref<Instance> Keep = G.Create(Class); Part* P = static_cast<Part*>(Keep.Get()); P->Set("Size", Size), P->Set("Position", At), P->Set("Anchored", Fixed), P->SetParent(G.Space); return P; }
template <class T = Vec3> static T Of(Instance* I, const char* N) { return I->As<T>(N); }

int main() {
    { // Свойства и типы
        Game G; auto P = G.Create("Part"); Check(P && !G.Create("Нет такого") && P->IsA("BasePart") && P->IsA("Instance") && !P->IsA("Model"), "Создание объектов и IsA");
        Check(P->Set("Transparency", .5) && P->As<double>("Transparency") == .5 && !P->Set("Transparency", std::string("x")) && !P->Set("ClassName", std::string("x")), "Свойства: запись, неверный тип, только чтение");
        Check(P->Set("Material", std::string("Ice")) && std::get<Choice>(P->Get("Material")).Index == (int)Material::Ice && std::fabs(P->As<double>("Slipperiness") - .98) < 1e-3, "Материал по имени меняет скользкость");
        Vec3 A{20, -130, 65}; P->Set("Orientation", A); Vec3 B = P->As<Vec3>("Orientation"); Check(Length(A - B) < .01f, "Углы туда и обратно"); Check(!P->Set("Position", Vec3{NAN, 0, 0}) && !P->Set("Size", Vec3{INFINITY, 1, 1}), "Бесконечности и NaN не принимаются");
        int Seen = 0; P->On("Changed:Color").Connect([&](const Values& V) { Seen += std::get<Color>(V[0]).R == 1; }); P->Set("Color", Color(1, 0, 0)), P->Set("Color", Color(1, 0, 0)); Check(Seen == 1, "Сигнал смены свойства приходит один раз"); P->SetAttribute("Урон", 5.); Check(std::get<double>(P->Attribute("Урон")) == 5, "Атрибуты");
    }
    { // Дерево
        Game G; auto F = G.Create("Folder", G.Space), M = G.Create("Model", F.Get()); auto* P = G.Make<Part>("Part", M.Get()); Check(P->Body >= 0 && G.Physics.Ids().size() == 1, "Часть в Workspace попадает в физику");
        F->SetParent(G.Storage); Check(P->Body < 0 && G.Physics.Ids().empty(), "Ветка уехала в хранилище - физики у неё нет"); Check(!F->SetParent(M.Get()), "Нельзя стать ребёнком своего потомка");
        F->SetParent(G.Space); int Gone = 0; P->On("Destroying").Connect([&](const Values&) { ++Gone; }); Ref<Instance> Keep = P; F->Destroy(); Check(Gone == 1 && P->Dead && !P->SetParent(G.Space) && G.Physics.Ids().empty(), "Destroy уничтожает ветку, вернуть её нельзя");
    }
    { // Клон со ссылками внутри
        Game G; auto M = G.Create("Model"); Part *A = G.Make<Part>("Part", M.Get()), *B = G.Make<Part>("WedgePart", M.Get()); B->Set("Position", Vec3{0, 3, 0}); auto W = G.Create("WeldConstraint", A); W->Set("Part0", Ref<Instance>(A)), W->Set("Part1", Ref<Instance>(B)); static_cast<Model*>(M.Get())->Primary = A;
        auto C = M->Clone(); C->SetParent(G.Space); auto* X = static_cast<Part*>(C->Children()[0].Get()); auto* J = static_cast<Weld*>(X->FindOf("WeldConstraint")); Check(J->A == X && J->B == C->Children()[1].Get() && static_cast<Model*>(C.Get())->Primary == X && static_cast<Part*>(C->Children()[1].Get())->Look().Kind == Shape::Wedge, "Клон: ссылки ведут внутрь копии");
        Run(G, .1f); Check(G.Physics.PartsOf(X->Body) && G.Physics.PartsOf(X->Body)->size() == 2, "Сварка склона работает в физике"); J->Set("Enabled", false); G.Physics.Regroup(); Check(!G.Physics.PartsOf(X->Body), "Enabled = false разрывает сварку");
        G.PivotTo(*C, {{50, 10, 0}, Quat::FromAxis({0, 1, 0}, 1.5707963f)}); Check(Length(X->Look().Position - Vec3{50, 10, 0}) < 1e-3f, "PivotTo переставляет модель");
    }
    { // События касания
        Game G; Block(G, {0, -.5f, 0}, {100, 1, 100}, true); Part* Pad = Block(G, {0, 2, 0}, {6, 4, 6}, true); Pad->Set("CanCollide", false); int In = 0, Out = 0; Pad->On("Touched").Connect([&](const Values&) { ++In; }), Pad->On("TouchEnded").Connect([&](const Values&) { ++Out; });
        Part* B = Block(G, {0, 12, 0}, {2, 2, 2}); Run(G, 2); B->Set("Position", Vec3{30, 5, 0}); Run(G, .5f); Check(In == 1 && Out == 1, "Touched и TouchEnded"); Part* Low = Block(G, {5, -490, 0}, {1, 1, 1}); Ref<Instance> K = Low; Run(G, 1); Check(Low->Dead, "Упавшее за край мира уничтожается");
    }
    { // Персонаж
        Game G; G.Physics.Ground.Fill(Shape::Box, {{0, -16, 0}, {}}, {400, 32, 400}, Material::Grass); for (int I = 0; I < 6; ++I) Block(G, {0, .5f + I, -20.f - I * 3}, {10, 1.f, 3}, true); Block(G, {0, 6, -40}, {10, 1, 12}, true); Block(G, {40, 5, 0}, {1, 30, 40}, true);
        auto* P = G.Join(1, "Игрок"); auto* C = G.Spawn(*P); auto* H = static_cast<Humanoid*>(C->FindOf("Humanoid")); Run(G, 2); Vec3 At = H->Root()->Look().Position; std::printf("      стоит на высоте %.2f (ждём 3.0)\n", At.Y); Check(std::fabs(At.Y - 3) < .15f && H->Grounded, "Персонаж стоит на рельефе");
        H->Set("MoveDirection", Vec3{0, 0, -1}); Run(G, 2.5f); At = H->Root()->Look().Position; std::printf("      после подъёма по ступеням: %.1f %.1f %.1f\n", At.X, At.Y, At.Z); Check(At.Z < -36 && At.Y > 9, "Поднимается по ступеням высотой 1"); Check(H->Root()->Look().Rotation.ToMatrix().B.Y > .999f, "Не заваливается");
        G.PivotTo(*C, {{0, 3, 0}, {}}); H->Set("MoveDirection", Vec3{1, 0, 0}); Run(G, 4); At = H->Root()->Look().Position; Check(At.X < 39.5f && At.X > 36, "Стена останавливает"); H->Set("MoveDirection", Vec3{}); H->Set("Jump", true); float Top = 0; for (int I = 0; I < 40; ++I) { G.Simulate(1 / 60.f); H->Set("Jump", false); Top = std::max(Top, H->Root()->Look().Position.Y); } std::printf("      высота прыжка %.1f\n", Top - 3); Check(Top > 8 && Top < 11, "Прыжок");
        int Died = 0; H->On("Died").Connect([&](const Values&) { ++Died; }); H->Set("Health", 0.), H->Set("Health", -5.); Check(Died == 1, "Died срабатывает один раз");
    }
    { // Плавные переходы
        Game G; Part* P = Block(G, {0, 0, 0}, {1, 1, 1}, true); int Done = 0; Tween* T = G.Animate(*P, 1, {{"Position", Vec3{10, 0, 0}}, {"Transparency", 1.}}, Easing::Linear); T->On("Completed").Connect([&](const Values&) { ++Done; }); Play(*T); Run(G, .5f); float X = P->Look().Position.X; Run(G, .6f); Check(std::fabs(X - 5) < .3f && P->Look().Position.X == 10 && P->Look().Transparency == 1 && Done == 1, "Tween: половина пути, конец, Completed");
    }
    { // Луч и взрыв
        Game G; G.Physics.Ground.Fill(Shape::Box, {{0, -16, 0}, {}}, {400, 32, 400}, Material::Sand); Part* A = Block(G, {0, 5, 0}, {4, 4, 4}, true); RayHit H; Check(G.RayCast({0, 20, 0}, {0, -50, 0}, H) && H.What == A && std::fabs(H.Distance - 13) < .01f && H.Normal.Y > .99f, "Луч попадает в часть");
        Check(G.RayCast({0, 20, 0}, {0, -50, 0}, H, {{A}}) && H.What == G.Land && H.Kind == Material::Sand && std::fabs(H.Distance - 20) < .05f, "Луч с исключением видит рельеф под ней"); Part* B = Block(G, {60, 2, 0}, {2, 2, 2}); Run(G, 2); G.Explode({60, 0, 0}, 10, 80); Run(G, .3f); Check(B->Look().Position.Y > 4, "Взрыв подбрасывает"); Run(G, 4); Check(B->Look().Position.Y < -5, "и роет яму");
    }
    { // Сохранение
        Game G; G.Physics.Ground.Fill(Shape::Sphere, {{0, 0, 0}, {}}, {60, 60, 60}, Material::Rock); Part* A = Block(G, {1, 40, 3}, {2, 3, 4}, true); A->Name = "Дом", A->Set("Material", std::string("Brick")), A->SetAttribute("Цена", 10.); Part* B = Block(G, {1, 44, 3}, {1, 1, 1}, false, "WedgePart"); auto W = G.Create("WeldConstraint", A); W->Set("Part0", Ref<Instance>(A)), W->Set("Part1", Ref<Instance>(B)); auto D = G.Create("Decal", A); D->Set("Face", std::string("Top")); auto Gui = G.Create("ScreenGui", G.StarterGui), L = G.Create("TextLabel", Gui.Get()); L->Set("Text", std::string("Привет")), L->Set("Size", Dim2{{1, 0}, {0, 30}}); G.Space->Set("Gravity", 50.);
        auto Data = G.Save(); Game Q; bool Ok = Q.Load(Data.data(), Data.size()); auto* A2 = static_cast<Part*>(Q.Space->Find("Дом")); std::printf("      карта: %zu байт\n", Data.size());
        Check(Ok && A2 && A2->Look().Size == Vec3{2, 3, 4} && A2->Fixed && std::get<double>(A2->Attribute("Цена")) == 10 && Q.Physics.Ground.Get({0, 3, 0}).Kind == Material::Rock && Q.Physics.GravityForce.Y == -50, "Карта загрузилась: части, атрибуты, рельеф, настройки"); auto* J = A2 ? static_cast<Weld*>(A2->FindOf("WeldConstraint")) : nullptr; Check(J && J->A == A2 && J->B && J->Joined && Q.StarterGui->Find("TextLabel", true)->As<std::string>("Text") == "Привет", "Ссылки и интерфейс тоже");
        uint32_t S = 5; int Good = 0; for (int I = 0; I < 3000; ++I) { auto X = Data; for (int K = 0; K < 4; ++K) S = S * 1664525 + 1013904223, X[4 + (S >> 8) % (X.size() - 4)] = uint8_t(S >> 24); if (I % 3 == 0) X.resize((S >> 5) % X.size()); Game Z; Good += Z.Load(X.data(), X.size()); } std::printf("      порченых карт принято %d из 3000 без падений\n", Good); Check(true, "Порченые карты не роняют движок");
    }
    std::printf(Failed ? "Провалено: %d\n" : "Все проверки пройдены\n", Failed); return Failed;
}
