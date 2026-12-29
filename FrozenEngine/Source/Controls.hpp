#pragma once
#include "Gui.hpp"

namespace Frozen {

class Controls { // Управление по умолчанию: слева джойстик, справа камера, два пальца - приближение, кнопка прыжка; на клавиатуре WASD и пробел. Всё можно отключить и сделать своё
public:
    bool On = true; float Yaw = 0, Pitch = .35f, Zoom = 14, Speed = .006f; Vec2 Pointer; std::vector<char> Keys = std::vector<char>(Enums()[KeyCodes].Items.size());
    void Touch(Game& G, int Id, int Phase, float X, float Y, float W, float H) { // Касания, которые не достались интерфейсу
        Pointer = {X, Y}; if (!On) return;
        if (Phase == 0) { bool Stick = X < W * .4f && Y > H * .35f && Left < 0 && Walking(G); if (Stick) Left = Id, From = {X, Y}, Way = {}; else Look.push_back({Id, {X, Y}}); return; }
        if (Id == Left) { if (Phase == 1) { Vec2 D{X - From.X, Y - From.Y}; float L = std::sqrt(D.X * D.X + D.Y * D.Y), R = std::min(W, H) * .12f; Way = L < R * .12f ? Vec2{} : D * (std::min(L / R, 1.f) / std::max(L, 1e-3f)); if (L > R) From = {X - D.X * R / L, Y - D.Y * R / L}; } else Left = -1, Way = {}; return; }
        auto It = std::find_if(Look.begin(), Look.end(), [&](auto& F) { return F.first == Id; }); if (It == Look.end()) return; if (Phase == 2) { Look.erase(It); return; }
        if (Look.size() == 2) { Vec2 O = Look[It == Look.begin()].second; auto Far = [&](Vec2 P) { return std::hypot(P.X - O.X, P.Y - O.Y); }; Zoom = std::clamp(Zoom * Far(It->second) / std::max(Far({X, Y}), 1.f), .5f, 80.f); } else Turn(X - It->second.X, Y - It->second.Y); It->second = {X, Y};
    }
    void Turn(float X, float Y) { Yaw -= X * Speed, Pitch = std::clamp(Pitch + Y * Speed, -1.4f, 1.5f); }
    void Wheel(float D) { Zoom = std::clamp(Zoom * std::pow(.88f, D), .5f, 80.f); }
    void Key(int Code, bool Down) { if (Code > 0 && Code < (int)Keys.size()) Keys[Code] = Down; }
    bool Held(const char* Name) const { int I = Enums()[KeyCodes].Find(Name); return I > 0 && Keys[I]; }
    bool Walking(const Game& G) const { return G.Me && G.Me->Character && G.Me->Character->FindOf("Humanoid"); }
    void Move(Game& G) { // Перед физикой: куда идти
        if (!On || !Walking(G)) return; auto& H = static_cast<Humanoid&>(*G.Me->Character->FindOf("Humanoid")); Vec2 M = Way; M.X += Held("D") + Held("Right") - Held("A") - Held("Left"), M.Y += Held("S") + Held("Down") - Held("W") - Held("Up"); float L = std::sqrt(M.X * M.X + M.Y * M.Y); if (L > 1) M = M * (1 / L);
        const bool Steered = L > .01f; if (Steered || Was) H.Going = false, H.Way = Vec3{M.X * std::cos(Yaw) + M.Y * std::sin(Yaw), 0, M.Y * std::cos(Yaw) - M.X * std::sin(Yaw)}; Was = Steered; H.Leap = Hop || Held("Space"); 
    }
    void Watch(Game& G, float Dt) { // После физики: камера за персонажем, сквозь стены не проходит
        CameraView& V = *G.View; if (!On || V.By != ViewBy::Custom) return; Instance* S = V.Subject ? V.Subject.Get() : G.Me && G.Me->Character ? G.Me->Character->FindOf("Humanoid") : nullptr; if (!S) return; Part* P = S->IsA("Humanoid") ? static_cast<Humanoid*>(S)->Root() : S->IsA("BasePart") ? static_cast<Part*>(S) : nullptr; if (!P) return;
        Vec3 At = P->Look().Position + Vec3{0, 1.6f, 0}; Mid = Length(At - Mid) > 20 ? At : Mid + (At - Mid) * std::min(1.f, Dt * 25); Quat Q = Quat::FromAxis({0, 1, 0}, Yaw) * Quat::FromAxis({1, 0, 0}, -Pitch); Vec3 Back = Q * Vec3{0, 0, 1}; float Far = Zoom; RayHit H; RayFilter F; F.Solid = true; if (G.Me && G.Me->Character) F.List = {G.Me->Character.Get()}; if (Zoom > 1 && G.RayCast(Mid, Back * (Zoom + .6f), H, F)) Far = std::max(.4f, H.Distance - .6f);
        V.Place = {Mid + Back * Far, Q}; const float Hide = Far < 1.6f ? 1.f : 0.f; if (G.Me && G.Me->Character && Hide != Hidden) { Hidden = Hide; G.Me->Character->Walk([&](Instance& I) { if (I.IsA("BasePart")) { static_cast<Part&>(I).Hidden = Hide; if (int B = static_cast<Part&>(I).Body; B >= 0) G.Physics.Alter(B); } }); ++G.SkinVersion; } // От первого лица себя не видно
    }
    void Buttons(Game& G) { // Джойстик и кнопка прыжка на экране
        if (!G.Me) return; Instance* Up = G.Me->Find("PlayerGui"); if (!Up) return; auto* S = Up->Find("TouchControls"); if (!On || !Show || !Walking(G)) { if (S) S->Destroy(), Hop = false; return; } if (S) return;
        auto Gui = G.Create("ScreenGui"); Gui->Name = "TouchControls", static_cast<ScreenGui&>(*Gui).Order = -10; auto B = G.Create("TextButton", Gui.Get()); B->Name = "Jump", B->Set("AnchorPoint", Vec2{1, 1}), B->Set("Position", Dim2{{1, -30}, {1, -30}}), B->Set("Size", Dim2{{0, 76}, {0, 76}}), B->Set("Text", std::string("▲")), B->Set("TextSize", 30.), B->Set("TextColor3", Color(1, 1, 1)), B->Set("BackgroundColor3", Color(.1f, .12f, .16f)), B->Set("BackgroundTransparency", .45); G.Create("UICorner", B.Get())->Set("CornerRadius", Dim{.5f, 0}); B->On("MouseButton1Down").Connect([this](const Values&) { Hop = true; }), B->On("MouseButton1Up").Connect([this](const Values&) { Hop = false; }), B->On("InputEnded").Connect([this](const Values&) { Hop = false; }); Gui->SetParent(Up);
    }
    bool Show = false; // Рисовать ли кнопки: на телефоне включается само после первого касания
private:
    int Left = -1; Vec2 From, Way; std::vector<std::pair<int, Vec2>> Look; bool Hop = false, Was = false; Vec3 Mid{0, -1e5f, 0}; float Hidden = 0;
};

} // namespace Frozen
