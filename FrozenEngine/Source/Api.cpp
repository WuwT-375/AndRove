#include "../Include/Frozen.h"
#include "../Include/Frozen.hpp"
using namespace Frozen;

struct FrozenEngine { Engine E; FrozenCallbacks C{}; explicit FrozenEngine(const Settings& S) : E(S) {} };
static Instance* In(FrozenObject* O) { return reinterpret_cast<Instance*>(O); }
static FrozenObject* Out(Instance* I) { if (I) I->Hold(); return reinterpret_cast<FrozenObject*>(I); }
static Material Kind0(const char* N) { return FindMaterial(N ? N : "", Material::Air); }
static Value ToValue(const FrozenValue& V) {
    const float* D = V.Data; switch (V.Kind) { case FrozenFlag: return V.Number != 0; case FrozenNumber: return V.Number; case FrozenText: case FrozenChoice: return std::string(V.Text ? V.Text : ""); case FrozenVector: return Vec3{D[0], D[1], D[2]}; case FrozenColor: return Color(D[0], D[1], D[2]); case FrozenPoint: return Vec2{D[0], D[1]}; case FrozenPlace: return Frame{{D[0], D[1], D[2]}, Quat{D[3], D[4], D[5], D[6]}.Unit()}; case FrozenDim: return Dim{D[0], D[1]}; case FrozenDim2: return Dim2{{D[0], D[1]}, {D[2], D[3]}}; case FrozenInstance: return Ref<Instance>(In(V.Object)); default: return {}; }
}
static FrozenValue FromValue(const Value& V, std::string& Keep) {
    FrozenValue O{}; auto Set = [&](int K, std::initializer_list<float> L) { O.Kind = K; int I = 0; for (float X : L) O.Data[I++] = X; };
    if (auto* B = std::get_if<bool>(&V)) O.Kind = FrozenFlag, O.Number = *B; else if (auto* N = std::get_if<double>(&V)) O.Kind = FrozenNumber, O.Number = *N; else if (auto* S = std::get_if<std::string>(&V)) Keep = *S, O.Kind = FrozenText, O.Text = Keep.c_str(); else if (auto* P = std::get_if<Vec3>(&V)) Set(FrozenVector, {P->X, P->Y, P->Z}); else if (auto* C = std::get_if<Color>(&V)) Set(FrozenColor, {C->R, C->G, C->B});
    else if (auto* Q = std::get_if<Vec2>(&V)) Set(FrozenPoint, {Q->X, Q->Y}); else if (auto* F = std::get_if<Frame>(&V)) Set(FrozenPlace, {F->Position.X, F->Position.Y, F->Position.Z, F->Rotation.X, F->Rotation.Y, F->Rotation.Z, F->Rotation.W}); else if (auto* D = std::get_if<Dim>(&V)) Set(FrozenDim, {D->Scale, D->Offset}); else if (auto* E = std::get_if<Dim2>(&V)) Set(FrozenDim2, {E->X.Scale, E->X.Offset, E->Y.Scale, E->Y.Offset}); else if (auto* H = std::get_if<Choice>(&V)) O.Kind = FrozenChoice, Keep = Enums()[H->Type].Items[H->Index], O.Text = Keep.c_str(); else if (auto* R = std::get_if<Ref<Instance>>(&V)) O.Kind = *R ? FrozenInstance : FrozenNil, O.Object = Out(R->Get());
    return O;
}

const char* FrozenVersion(void) { return "Frozen Engine V1.0"; }
FrozenEngine* FrozenCreate(int M, const FrozenCallbacks* C) {
    Settings S; S.Kind = Mode(std::clamp(M, 0, 2)); auto* E = new FrozenEngine(S); if (C) E->C = *C; const auto K = E->C; void* U = K.User;
    if (K.Send) E->E.OnSend = [=](int P, const uint8_t* D, size_t N) { K.Send(U, P, D, N); }; if (K.Request) E->E.OnRequest = [=](const std::string& N) { K.Request(U, N.c_str()); }; if (K.Print) E->E.OnPrint = [=](const std::string& T, int L) { K.Print(U, T.c_str(), L); };
    if (K.Accept) E->E.OnAccept = [=](int P, const std::string& N, double Id, const std::string& W) { return K.Accept(U, P, N.c_str(), Id, W.c_str()) != 0; }; if (K.Joined) E->E.OnJoined = [=](bool Ok, const std::string& W) { K.Joined(U, Ok, W.c_str()); }; if (K.Keyboard) E->E.OnKeyboard = [=](bool Show, const std::string& T) { K.Keyboard(U, Show, T.c_str()); }; return E;
}
void FrozenDestroy(FrozenEngine* E) { delete E; } void FrozenSnapshot(FrozenEngine* E, int W, int H, unsigned char* P) { E->E.Snapshot(W, H, P); } void FrozenStep(FrozenEngine* E, float T) { E->E.Step(T); } int FrozenDraw(FrozenEngine* E, int W, int H, float T, unsigned F) { return E->E.Draw(W, H, T, F); } void FrozenContextLost(FrozenEngine* E) { E->E.ContextLost(); }
void FrozenQuality(FrozenEngine* E, float S, float B, int Sh, float D) { E->E.Quality(S, B, Sh != 0, D); } void FrozenInterfaceScale(FrozenEngine* E, float S) { E->E.InterfaceScale(S); }
FrozenObject* FrozenNew(FrozenEngine* E, const char* C, FrozenObject* P) { return Out(E->E.Create(C, In(P)).Get()); } FrozenObject* FrozenService(FrozenEngine* E, const char* N) { return Out(E->E.Service(N)); } FrozenObject* FrozenFind(FrozenObject* O, const char* N, int D) { return Out(In(O)->Find(N, D != 0)); }
int FrozenChildren(FrozenObject* O, FrozenObject** Buf, int Room) { auto& C = In(O)->Children(); for (int I = 0; I < std::min(Room, (int)C.size()); ++I) Buf[I] = Out(C[I].Get()); return (int)C.size(); } int FrozenSetParent(FrozenObject* O, FrozenObject* P) { return In(O)->SetParent(In(P)); }
int FrozenSet(FrozenObject* O, const char* N, const FrozenValue* V) { return In(O)->Set(N, ToValue(*V)); } int FrozenGet(FrozenObject* O, const char* N, FrozenValue* V) { static thread_local std::string Keep; *V = FromValue(In(O)->Get(N), Keep); return V->Kind != FrozenNil; }
int FrozenListen(FrozenObject* O, const char* Ev, void (*Call)(void*, int, const FrozenValue*), void* U) { if (!In(O)->Class.HasEvent(Ev)) return 0; In(O)->On(Ev).Connect([=](const Values& V) { std::vector<std::string> Keep(V.size()); std::vector<FrozenValue> A(V.size()); for (size_t I = 0; I < V.size(); ++I) A[I] = FromValue(V[I], Keep[I]); Call(U, (int)A.size(), A.data()); for (auto& X : A) if (X.Object) In(X.Object)->Release(); }); return 1; }
FrozenObject* FrozenClone(FrozenObject* O) { return Out(In(O)->Clone().Get()); } void FrozenRemove(FrozenObject* O) { In(O)->Destroy(); } void FrozenRelease(FrozenObject* O) { if (O) In(O)->Release(); }
void FrozenFillBall(FrozenEngine* E, float X, float Y, float Z, float R, const char* M) { E->E.FillBall({X, Y, Z}, R, Kind0(M)); } void FrozenFillBlock(FrozenEngine* E, const float P[7], float X, float Y, float Z, const char* M) { E->E.FillBlock({{P[0], P[1], P[2]}, Quat{P[3], P[4], P[5], P[6]}.Unit()}, {X, Y, Z}, Kind0(M)); } void FrozenExplode(FrozenEngine* E, float X, float Y, float Z, float R, float F, int D) { E->E.Explode({X, Y, Z}, R, F, D != 0); }
int FrozenRayCast(FrozenEngine* E, const float F[3], const float W[3], FrozenObject** O, float P[3], float N[3]) { Hit H; if (!E->E.RayCast({F[0], F[1], F[2]}, {W[0], W[1], W[2]}, H)) return 0; if (O) *O = Out(H.What.Get()); if (P) P[0] = H.Position.X, P[1] = H.Position.Y, P[2] = H.Position.Z; if (N) N[0] = H.Normal.X, N[1] = H.Normal.Y, N[2] = H.Normal.Z; return 1; }
int FrozenProvide(FrozenEngine* E, const char* N, const void* D, size_t S) { return E->E.Provide(N, D, S); } int FrozenProvidePixels(FrozenEngine* E, const char* N, int W, int H, const uint8_t* P) { return E->E.ProvidePixels(N, W, H, P); }
int FrozenTouch(FrozenEngine* E, int I, int P, float X, float Y) { return E->E.Touch(I, P, X, Y); } void FrozenKey(FrozenEngine* E, const char* N, int D) { E->E.Key(N, D != 0); } void FrozenType(FrozenEngine* E, const char* T, int W) { E->E.Type(T, W != 0); }
void FrozenReceive(FrozenEngine* E, int P, const uint8_t* D, size_t N) { E->E.Receive(P, D, N); } void FrozenConnect(FrozenEngine* E, const char* N, double U, const char* P) { E->E.Connect(N, U, P ? P : ""); } void FrozenDisconnect(FrozenEngine* E, int P) { E->E.Disconnect(P); } void FrozenJoin(FrozenEngine* E, double U, const char* N) { E->E.Join(U, N); }
int FrozenRun(FrozenEngine* E, const char* S, const char* N) { return E->E.Run(S, N ? N : "команда"); } void FrozenBindLuau(FrozenEngine* E, void* L) { E->E.Bind((lua_State*)L); }
size_t FrozenSave(FrozenEngine* E, void* O, size_t Room) { auto D = E->E.Save(); if (O && Room >= D.size()) std::memcpy(O, D.data(), D.size()); return D.size(); } int FrozenLoad(FrozenEngine* E, const void* D, size_t N) { return E->E.Load(D, N); }
