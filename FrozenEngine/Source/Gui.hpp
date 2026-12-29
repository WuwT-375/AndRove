#pragma once
#include "Game.hpp"

namespace Frozen {

class Interface { // Раскладка интерфейса в готовый список прямоугольников. Пересчитывается, только когда что-то поменялось
public:
    struct Box { float X = 0, Y = 0, W = 0, H = 0; float Right() const { return X + W; } float Bottom() const { return Y + H; } Box Cut(const Box& B) const { float L = std::max(X, B.X), T = std::max(Y, B.Y); return {L, T, std::max(0.f, std::min(Right(), B.Right()) - L), std::max(0.f, std::min(Bottom(), B.Bottom()) - T)}; } bool Has(float Px, float Py) const { return Px >= X && Py >= Y && Px < Right() && Py < Bottom(); } };
    struct Quad { Box At; float U0 = 0, V0 = 0, U1 = 0, V1 = 0; uint32_t Tint = 0; int Skin = 0; float Round = 0, Rim = 0, Turn = 0; Box Clip; Vec2 Mid; }; // Skin: 0 - буквы и заливка из атласа, больше - номер картинки. Round - радиус углов, Rim - толщина рамки (0 - заливка), Turn - поворот вокруг Mid
    struct Board { Billboard* What; int From, Count; Vec2 Size; }; // Табличка в мире: её часть списка разложена от нуля
    std::vector<Quad> Quads; std::vector<Board> Boards; int Flat = 0; uint32_t Version = 0; float Scale = 1; // Flat - сколько прямоугольников у обычных экранов, дальше - таблички. Scale - точек экрана в одной единице интерфейса
    std::function<void(bool Show, const std::string& Text)> Keyboard; // Показать или спрятать экранную клавиатуру

    bool Update(Game& G, float Width, float Height) { // true - список изменился
        Width /= Scale, Height /= Scale; if (Seen == G.GuiVersion && Wide == Width && High == Height && Epoch == G.Assets.Text.Epoch && Ready == Loaded(G)) return false;
        for (int Try = 0; Try < 2; ++Try) { // Если по ходу дела атлас букв переполнился, раскладываем ещё раз
            Seen = G.GuiVersion, Wide = Width, High = Height, Epoch = G.Assets.Text.Epoch, Ready = Loaded(G); Quads.clear(), Boards.clear(), Order.clear(); Book = &G.Assets; Box All{0, 0, Width, Height};
            std::vector<ScreenGui*> Screens; if (Instance* P = G.Me ? G.Me->Find("PlayerGui") : nullptr) for (auto& C : P->Children()) if (C->IsA("ScreenGui") && static_cast<ScreenGui*>(C.Get())->On) Screens.push_back(static_cast<ScreenGui*>(C.Get()));
            std::stable_sort(Screens.begin(), Screens.end(), [](auto* A, auto* B) { return A->Order < B->Order; }); for (auto* S : Screens) S->At = {}, S->Area = {Width, Height}, Inside(*S, All, All, 0, 1);
            Flat = (int)Quads.size(); G.Space->Walk([&](Instance& I) { if (I.IsA("BillboardGui")) if (auto& B = static_cast<Billboard&>(I); B.On) { Vec2 S{B.Size.X.Offset + B.Size.X.Scale * 50, B.Size.Y.Offset + B.Size.Y.Scale * 50}; int From = (int)Quads.size(); Box Own{0, 0, S.X, S.Y}; Inside(B, Own, {-1e5f, -1e5f, 2e5f, 2e5f}, 0, 1); Boards.push_back({&B, From, (int)Quads.size() - From, S}); } });
            if (Epoch == G.Assets.Text.Epoch) break;
        }
        ++Version; return true;
    }
    GuiObject* Hit(float X, float Y, bool Scroll = false) const { for (size_t I = Order.size(); I--;) { GuiObject* O = Order[I]; if (Scroll ? O->IsA("ScrollingFrame") : O->Active) if (X >= O->Low.X && Y >= O->Low.Y && X < O->High.X && Y < O->High.Y) return O; } return nullptr; }
    bool Point(Game& G, int Id, int Phase, float X, float Y) { // Касание или мышь: 0 - начало, 1 - движение, 2 - конец. true - досталось интерфейсу
        X /= Scale, Y /= Scale; Value Where = Vec2{X, Y};
        if (Phase == 0) {
            GuiObject *O = Hit(X, Y), *S = Hit(X, Y, true); if (Instance* F = Focus.Get(); F && F != O) Blur(G, false);
            if (!O && !S) return false;
            Fingers.push_back({Id, Weak(O), Weak(S), {X, Y}, {X, Y}, false}); if (O) { O->Down = true, O->Touch(); O->Fire("InputBegan", {Where}); if (O->Button()) O->Fire("MouseButton1Down", {(double)X, (double)Y}); } return true;
        }
        auto It = std::find_if(Fingers.begin(), Fingers.end(), [&](auto& F) { return F.Id == Id; }); if (It == Fingers.end()) return false;
        Ref<Instance> Keep = It->What, Pane = It->Pane; auto* O = static_cast<GuiObject*>(Keep.Get()); auto* S = static_cast<GuiObject*>(Pane.Get());
        if (Phase == 1) {
            if (S && !It->Moved && Length(Vec3{X - It->Start.X, Y - It->Start.Y, 0}) > 8) { It->Moved = true; if (O) O->Down = false, O->Touch(); }
            if (S && It->Moved) { Vec2 Most{std::max(0.f, S->Canvas.X.Of(S->Area.X) - S->Area.X), std::max(0.f, S->Canvas.Y.Of(S->Area.Y) - S->Area.Y)}, N{std::clamp(S->Scroll.X - (X - It->Last.X), 0.f, Most.X), std::clamp(S->Scroll.Y - (Y - It->Last.Y), 0.f, Most.Y)}; S->Set("CanvasPosition", N); }
            It->Last = {X, Y}; if (O) O->Fire("InputChanged", {Where}); return true;
        }
        bool Moved = It->Moved; Fingers.erase(It); if (!O) return true;
        O->Down = false, O->Touch(), O->Fire("InputEnded", {Where}); if (O->Button()) O->Fire("MouseButton1Up", {(double)X, (double)Y});
        if (!Moved && !O->Dead && X >= O->Low.X && Y >= O->Low.Y && X < O->High.X && Y < O->High.Y) { if (O->Button()) O->Fire("Activated"), O->Fire("MouseButton1Click"); else if (O->IsA("TextBox")) { Focus = O, O->Focused = true, O->Touch(), O->Fire("Focused"); if (Keyboard) Keyboard(true, O->Text); } }
        return true;
    }
    bool Typing() const { return bool(Focus); }
    void Type(Game& G, const std::string& Text, bool Whole = false) { // Ввод с клавиатуры. Whole - заменить весь текст, как это делает Android
        auto* O = static_cast<GuiObject*>(Focus.Get()); if (!O) return; std::string T = Whole ? "" : O->Text;
        for (size_t I = 0; I < Text.size();) { size_t Was = I; uint32_t C = Letters::Next(Text, I); if (C == '\b') { while (!T.empty() && ((uint8_t)T.back() & 0xC0) == 0x80) T.pop_back(); if (!T.empty()) T.pop_back(); } else if (C == '\n' || C == '\r') { O->Set("Text", T); return Blur(G, true); } else T.append(Text, Was, I - Was); }
        O->Set("Text", T);
    }
    void Blur(Game&, bool Enter) { Ref<Instance> K = Focus; Focus = nullptr; if (!K) return; auto* O = static_cast<GuiObject*>(K.Get()); O->Focused = false, O->Touch(), O->Fire("FocusLost", {Enter}); if (Keyboard) Keyboard(false, ""); }

private:
    struct Finger { int Id; Weak What, Pane; Vec2 Start, Last; bool Moved; };
    std::vector<Finger> Fingers; Weak Focus; std::vector<GuiObject*> Order; uint32_t Seen = 0, Epoch = 0; float Wide = 0, High = 0; size_t Ready = 0; Content* Book = nullptr; // Order - элементы в порядке рисования
    static size_t Loaded(const Game& G) { size_t N = 0; for (auto& P : G.Assets.Pictures) N += P->Ready; return N; }
    static uint32_t Pack(Color C, float Clear) { auto B = [](float V) { return uint32_t(std::clamp(V, 0.f, 1.f) * 255 + .5f); }; return B(C.R) | B(C.G) << 8 | B(C.B) << 16 | B(1 - Clear) << 24; }
    static const GuiRule* Rule(const Instance& I, const char* Class) { return static_cast<const GuiRule*>(I.FindOf(Class)); }
    static void Shape(const GuiObject& O, float W, float H, float& Ow, float& Oh) { Ow = std::max(0.f, O.Size.X.Of(W)), Oh = std::max(0.f, O.Size.Y.Of(H)); if (auto* R = Rule(O, "UIAspectRatioConstraint"); R && R->Aspect > 0) { if (Ow > Oh * R->Aspect) Ow = Oh * R->Aspect; else Oh = Ow / R->Aspect; } }

    void Inside(Instance& I, Box Area, const Box& Clip, float Turn, int Depth) { // Разложить детей элемента в прямоугольнике Area
        if (Depth > 60) return;
        if (auto* P = Rule(I, "UIPadding")) { float L = P->Left.Of(Area.W), T = P->Top.Of(Area.H); Area = {Area.X + L, Area.Y + T, std::max(0.f, Area.W - L - P->Right.Of(Area.W)), std::max(0.f, Area.H - T - P->Bottom.Of(Area.H))}; }
        std::vector<GuiObject*> Kids; for (auto& C : I.Children()) if (C->IsA("GuiObject")) if (auto* O = static_cast<GuiObject*>(C.Get()); O->Visible) Kids.push_back(O);
        if (Kids.empty()) return;
        std::vector<Box> At(Kids.size()); const GuiRule *List = Rule(I, "UIListLayout"), *Grid = Rule(I, "UIGridLayout"), *Way = List ? List : Grid; std::vector<int> Seq(Kids.size()); std::iota(Seq.begin(), Seq.end(), 0);
        if (Way) {
            std::stable_sort(Seq.begin(), Seq.end(), [&](int A, int B) { return Way->Sort == SortBy::Name ? Kids[A]->Name < Kids[B]->Name : Kids[A]->Layout < Kids[B]->Layout; }); const bool Across = Way->Flow == FlowTo::Horizontal; const float Sx = (int)Way->SideH * .5f, Sy = (int)Way->SideV * .5f;
            if (List) { float Gap = List->Gap.Of(Across ? Area.W : Area.H), Sum = -Gap; for (int K : Seq) Shape(*Kids[K], Area.W, Area.H, At[K].W, At[K].H), Sum += (Across ? At[K].W : At[K].H) + Gap; float P = Across ? Area.X + (Area.W - Sum) * Sx : Area.Y + (Area.H - Sum) * Sy; for (int K : Seq) { Box& B = At[K]; B.X = Across ? P : Area.X + (Area.W - B.W) * Sx, B.Y = Across ? Area.Y + (Area.H - B.H) * Sy : P, P += (Across ? B.W : B.H) + Gap; } }
            else { float W = std::max(1.f, Grid->Cell.X.Of(Area.W)), H = std::max(1.f, Grid->Cell.Y.Of(Area.H)), Gx = Grid->Between.X.Of(Area.W), Gy = Grid->Between.Y.Of(Area.H); int N = (int)Seq.size(), Row = std::max(1, int(Across ? (Area.W + Gx + .01f) / (W + Gx) : (Area.H + Gy + .01f) / (H + Gy))), Cols = Across ? std::min(Row, N) : (N + Row - 1) / Row, Rows = Across ? (N + Row - 1) / Row : std::min(Row, N); float X0 = Area.X + (Area.W - Cols * (W + Gx) + Gx) * Sx, Y0 = Area.Y + (Area.H - Rows * (H + Gy) + Gy) * Sy; for (int K = 0; K < N; ++K) At[Seq[K]] = {X0 + (Across ? K % Row : K / Row) * (W + Gx), Y0 + (Across ? K / Row : K % Row) * (H + Gy), W, H}; }
        } else for (size_t K = 0; K < Kids.size(); ++K) { auto& O = *Kids[K]; Box& B = At[K]; Shape(O, Area.W, Area.H, B.W, B.H), B.X = Area.X + O.Position.X.Of(Area.W) - O.Anchor.X * B.W, B.Y = Area.Y + O.Position.Y.Of(Area.H) - O.Anchor.Y * B.H; }
        std::iota(Seq.begin(), Seq.end(), 0), std::stable_sort(Seq.begin(), Seq.end(), [&](int A, int B) { return Kids[A]->Z < Kids[B]->Z; }); for (int K : Seq) Draw(*Kids[K], At[K], Clip, Turn, Depth);
    }
    void Draw(GuiObject& O, Box B, const Box& Clip, float Turn, int Depth) {
        O.At = {B.X, B.Y}, O.Area = {B.W, B.H}; Turn += O.Turn * .017453293f; Box Seen = B.Cut(Clip); O.Low = {Seen.X, Seen.Y}, O.High = {Seen.Right(), Seen.Bottom()}; Order.push_back(&O); if ((Seen.W <= 0 || Seen.H <= 0) && !Turn && O.Clips) return;
        const GuiRule *Corner = Rule(O, "UICorner"), *Stroke = Rule(O, "UIStroke"); float R = Corner ? std::min(Corner->Corner.Of(std::min(B.W, B.H)), std::min(B.W, B.H) / 2) : 0; Vec2 Mid{B.X + B.W / 2, B.Y + B.H / 2}; const float Solid = 1.5f / Letters::Side; Color Back = O.Back; if (O.Down && O.Button()) Back = Color(Vec3(Back) * .75f);
        auto Put = [&](Box At, uint32_t Tint, int Skin, float Round, float Rim, float U0, float V0, float U1, float V1) { if (Tint >> 24 && At.X < Clip.Right() + 1 && At.Y < Clip.Bottom() + 1 && At.Right() > Clip.X - 1 && At.Bottom() > Clip.Y - 1) Quads.push_back({At, U0, V0, U1, V1, Tint, Skin, Round, Rim, Turn, Clip, Mid}); }; auto Fill = [&](Box At, uint32_t Tint, float Round, float Rim) { Put(At, Tint, 0, Round, Rim, Solid, Solid, Solid, Solid); };
        if (O.BackClear < 1) { if (O.Border > 0 && !Corner && !Stroke) { float W = (float)O.Border; Fill({B.X - W, B.Y - W, B.W + W * 2, B.H + W * 2}, Pack(O.Rim, O.BackClear), 0, 0); } Fill(B, Pack(Back, O.BackClear), R, 0); }
        if (O.Skin && O.ImageClear < 1 && Book->Pictures[O.Skin]->Ready) Put(B, Pack(O.ImageTint, O.ImageClear), O.Skin, R, 0, 0, 0, 1, 1);
        if (Stroke && Stroke->Clear < 1 && Stroke->Thick > 0) { float W = Stroke->Thick; Fill({B.X - W, B.Y - W, B.W + W * 2, B.H + W * 2}, Pack(Stroke->Tint, Stroke->Clear), R + W, W); }
        if (O.InkClear < 1 && (!O.Text.empty() || (!O.Hint.empty() && !O.Focused) || O.Focused)) Write(O, B, Put, Fill);
        Box Own = O.Clips ? Seen : Clip, Area = B; bool Pane = O.IsA("ScrollingFrame");
        if (Pane) { float W = std::max(B.W, O.Canvas.X.Of(B.W)), H = std::max(B.H, O.Canvas.Y.Of(B.H)); O.Scroll = {std::clamp(O.Scroll.X, 0.f, W - B.W), std::clamp(O.Scroll.Y, 0.f, H - B.H)}, Area = {B.X - O.Scroll.X, B.Y - O.Scroll.Y, W, H}; }
        Inside(O, Area, Own, Turn, Depth + 1);
        if (Pane && O.Bar > 0) { const uint32_t Tint = Pack(Color(.2f, .2f, .2f), .4f); if (Area.H > B.H + .5f) Fill({B.Right() - O.Bar, B.Y + O.Scroll.Y / Area.H * B.H, (float)O.Bar, B.H * B.H / Area.H}, Tint, O.Bar / 2.f, 0); if (Area.W > B.W + .5f) Fill({B.X + O.Scroll.X / Area.W * B.W, B.Bottom() - O.Bar, B.W * B.W / Area.W, (float)O.Bar}, Tint, O.Bar / 2.f, 0); }
    }
    template <class P, class F> void Write(GuiObject& O, const Box& B, P&& Put, F&& Fill) {
        Letters& L = Book->Text; const bool Hint = O.Text.empty() && !O.Focused; const std::string& T = Hint ? O.Hint : O.Text; float Size = std::clamp(O.InkSize, 1.f, 200.f);
        if (O.Scaled && !T.empty()) { // Самый крупный размер, при котором текст помещается: ширины при одном размере пересчитываются в другой
            const int Base = 32; float Line = L.Line(Base) / Base, Low = 1, High = std::min(200.f, B.H / Line); auto Fits = [&](float S) { auto Rows = L.Break(T, Base, O.Wrapped ? B.W * Base / S : 0); float W = 0; for (auto& R : Rows) W = std::max(W, R.Width); return W * S / Base <= B.W + .5f && Rows.size() * Line * S <= B.H + .5f; }; if (!Fits(High)) { for (int I = 0; I < 9; ++I) { float M = (Low + High) / 2; (Fits(M) ? Low : High) = M; } Size = Low; } else Size = High;
        }
        const int Px = std::max(1, (int)std::lround(Size * Scale)); const float K = 1 / Scale, Line = L.Line(Px) * K; auto Rows = L.Break(T, Px, O.Wrapped || O.Scaled ? B.W * Scale : 0); float Y = B.Y + (B.H - Line * Rows.size()) * ((int)O.AlignY * .5f), X = B.X; const uint32_t Tint = Pack(O.Ink, Hint ? .5f + O.InkClear / 2 : O.InkClear);
        for (auto& R : Rows) { X = B.X + (B.W - R.Width * K) * ((int)O.AlignX * .5f); float By = std::round((Y + L.Rise(Px) * K) * Scale) * K; for (size_t I = R.From; I < R.To;) { const auto& G = L.Get(Letters::Next(T, I), Px); if (G.W) Put(Box{(std::round(X * Scale) + G.Dx) * K, By + G.Dy * K, G.W * K, G.H * K}, Tint, 0, 0.f, 0.f, G.X / float(Letters::Side), G.Y / float(Letters::Side), (G.X + G.W) / float(Letters::Side), (G.Y + G.H) / float(Letters::Side)); X += G.Advance * K; } Y += Line; }
        if (O.Focused) Fill(Box{X + 1, Y - Line, 2, Line}, Tint, 0.f, 0.f); // Курсор ввода
    }
};

} // namespace Frozen
