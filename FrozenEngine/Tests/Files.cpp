// Проверки файлов: модели GLB и OBJ, картинки, шрифты - целые и порченые. Запуск: TestFiles [папка с примером]
#include "Font.hpp"
#include "Model.hpp"
#include <cstdio>
#include <fstream>
#include <iterator>
#include <random>
using namespace Frozen;

static int Bad = 0;
static void Check(bool Ok, const char* Name) { std::printf("%s %s\n", Ok ? "OK   " : "СБОЙ ", Name); if (!Ok) ++Bad; }
static std::vector<uint8_t> File(const std::string& Path) { std::ifstream F(Path, std::ios::binary); return {std::istreambuf_iterator<char>(F), {}}; }
static bool Sane(const Mesh& M) { // Все номера вершин внутри массива, все числа конечны
    if (M.Levels.empty()) return false; for (auto& V : M.Vertices) if (!std::isfinite(V.P.X + V.P.Y + V.P.Z + V.N.X + V.N.Y + V.N.Z)) return false;
    for (auto& L : M.Levels) { for (uint32_t I : L.Index) if (I >= M.Vertices.size()) return false; for (auto& P : L.Parts) if (P.From < 0 || P.Count < 0 || size_t(P.From) + P.Count > L.Index.size() || P.Picture >= (int)M.Pictures.size()) return false; } return M.Shell != nullptr;
}

int main(int Count, char** Args) {
    std::string Folder = Count > 1 ? Args[1] : "Samples/World"; auto Glb = File(Folder + "/Tree.glb"), Png = File(Folder + "/Logo.png"); if (Glb.empty() || Png.empty()) return std::fprintf(stderr, "Нет файлов в %s\n", Folder.c_str()), 1;
    Mesh M; Check(Mesh::Load(Glb.data(), Glb.size(), M) && Sane(M), "GLB загружен"); Check(M.Levels[0].Parts.size() == 2 && M.Pictures.size() == 1 && M.Pictures[0].Width == 64, "GLB: два материала и картинка внутри файла"); Check(std::fabs(M.Size.Y - 19) < .01f && std::fabs(M.Size.X - 10.4f) < .1f, "GLB: размер из файла");
    Check(M.Levels.size() >= 2 && M.Levels.back().Index.size() * 2 < M.Levels[0].Index.size(), "GLB: лёгкие уровни построены"); float Up = 0; for (size_t I = 0; I + 2 < M.Levels[0].Index.size(); I += 3) { auto *A = &M.Vertices[M.Levels[0].Index[I]], *B = &M.Vertices[M.Levels[0].Index[I + 1]], *C = &M.Vertices[M.Levels[0].Index[I + 2]]; Up += Dot(Cross(B->P - A->P, C->P - A->P), A->N) > 0; } Check(Up > M.Levels[0].Index.size() / 3 * .99f, "GLB: порядок вершин совпадает с нормалями");
    Image P; Check(Image::Load(Png.data(), Png.size(), P) && P.Width == 256 && P.Height == 256 && !P.Clear, "PNG загружен"); auto Again = P.ToPng(); Image Q; Check(Image::Load(Again.data(), Again.size(), Q) && Q.Data == P.Data, "PNG сохранён и прочитан без потерь");
    const char* Obj = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nv 0 0 1\nvt 0 0\nvt 1 0\nvt 1 1\nf 1/1 2/2 3/3 4/1\nf 1 4 5\nf -5 -1 -4\nusemtl B\nf 2 5 3\n"; Check(Mesh::Load((const uint8_t*)Obj, std::strlen(Obj), M) && Sane(M) && M.Levels[0].Index.size() == 15, "OBJ: четырёхугольники, отрицательные номера, текстуры");

    std::mt19937 R(7); auto Spoil = [&](std::vector<uint8_t> D) { switch (R() % 4) { case 0: D.resize(R() % D.size()); break; case 1: for (int I = R() % 8; I >= 0 && !D.empty(); --I) D[R() % D.size()] = (uint8_t)R(); break; case 2: for (int I = R() % 4; I >= 0; --I) D[R() % std::min<size_t>(D.size(), 1500)] = (uint8_t)R(); break; default: { size_t A = R() % D.size(), N = std::min<size_t>(R() % 64, D.size() - A); D.erase(D.begin() + (ptrdiff_t)A, D.begin() + ptrdiff_t(A + N)); } } return D; };
    int Took = 0, Wrong = 0; for (int I = 0; I < 6000; ++I) { auto D = Spoil(Glb); if (Mesh::Load(D.data(), D.size(), M)) ++Took, Wrong += !Sane(M); } std::printf("      порченых моделей принято %d из 6000\n", Took); Check(!Wrong, "Порченые GLB: без падений и негодных сеток");
    std::string Digits = "\"componentType\":", J((const char*)Glb.data(), Glb.size()); Took = Wrong = 0; for (int I = 0; I < 6000; ++I) { std::string S = J; for (int K = R() % 3; K >= 0; --K) { size_t A = 20 + R() % 1400; while (A < S.size() && !std::isdigit((unsigned char)S[A])) ++A; if (A < S.size()) S[A] = char('0' + R() % 10); } if (Mesh::Load((const uint8_t*)S.data(), S.size(), M)) ++Took, Wrong += !Sane(M); } std::printf("      с неверными числами принято %d из 6000\n", Took); Check(!Wrong, "Неверные номера и размеры внутри GLB не опасны");
    Took = Wrong = 0; for (int I = 0; I < 3000; ++I) { auto D = Spoil(Png); if (Image::Load(D.data(), D.size(), P)) ++Took, Wrong += P.Data.size() != size_t(P.Width) * P.Height * 4; } Check(!Wrong, "Порченые PNG"); Wrong = 0; for (int I = 0; I < 3000; ++I) { std::string S = Obj; for (int K = R() % 6; K >= 0; --K) S[R() % S.size()] = "0123456789-/ .ve\nf"[R() % 18]; if (Mesh::Load((const uint8_t*)S.data(), S.size(), M)) Wrong += !Sane(M); } Check(!Wrong, "Порченые OBJ");
    for (const char* Path : {"/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/system/fonts/Roboto-Regular.ttf"}) if (auto Ttf = File(Path); !Ttf.empty()) { // Шрифт есть не везде
        for (int I = 0; I < 1500; ++I) { auto D = Ttf; for (int K = R() % 12; K >= 0; --K) D[R() % (R() % 2 ? 4000 : D.size())] = (uint8_t)R(); if (I % 5 == 0) D.resize(R() % D.size()); Letters L; if (L.Add(std::move(D))) for (uint32_t C : {0x41u, 0x416u, 0x67u, 0xE9u, 0x40u}) L.Get(C, 24); } Check(true, "Порченые шрифты не роняют движок"); break; }
    std::puts(Bad ? "Есть сбои" : "Все проверки пройдены"); return Bad;
}
