#pragma once
#include "Font.hpp"
#include "Model.hpp"

namespace Frozen {

class Content { // Картинки и модели по именам. Приложение загружает их само: Request просит файл, Provide отдаёт байты - хоть сразу, хоть через минуту
public:
    struct Picture { std::string Name; Image Data; int Width = 0, Height = 0; bool Ready = false, Clear = false; uint32_t Version = 0, Gpu = 0, Sent = 0; }; // Gpu, Sent - текстура видеокарты и версия, которая в ней лежит
    struct Model { std::string Name; Mesh Data; bool Ready = false; uint32_t Version = 0, Sent = 0; std::vector<int> Skins; bool Hollow = false; }; // Skins - номера встроенных картинок, Hollow - есть только форма для столкновений
    std::vector<std::unique_ptr<Picture>> Pictures; std::vector<std::unique_ptr<Model>> Models; // Нулевые места - пустые
    std::function<void(const std::string& Name)> Request; std::function<void(int Model)> Loaded; Letters Text;
    bool Blind = false; // Картинки не нужны: их не просят и не раскрывают, а от моделей остаётся только форма для столкновений
    bool Keep = false; // Хранить ли картинки в памяти после отправки в видеокарту (нужно программному рендереру)
    Content() { Pictures.push_back(std::make_unique<Picture>()), Models.push_back(std::make_unique<Model>()); }
    int PictureOf(const std::string& Name) { return Slot(Pictures, Named, Name, !Blind); }
    int ModelOf(const std::string& Name) { return Slot(Models, Shaped, Name, true); }
    void Strip() { // Отдать всё, что нужно только для картинки. Номера остаются: объекты ссылаются на них
        Blind = true, Keep = false, Text.Free(); for (auto& P : Pictures) if (!P->Name.empty()) P->Data = {}, P->Ready = false;
        for (auto& M : Models) if (M->Ready) M->Data.Hollowed(), M->Hollow = true;
    }
    void Restore() { // Картинка снова нужна: то, что выброшено или не просили, приложение отдаёт заново
        Blind = false; if (!Request) return;
        std::vector<std::string> Ask; for (auto& P : Pictures) if (!P->Ready && !P->Name.empty() && P->Name.find('#') == P->Name.npos) Ask.push_back(P->Name);
        for (auto& M : Models) if (M->Hollow) Ask.push_back(M->Name);
        for (auto& Name : Ask) Request(Name);
    }
    bool Provide(const std::string& Name, const uint8_t* Data, size_t Size) { // Байты файла: PNG, GLB, OBJ или то, что понимает Image::Decoder
        bool Ok = false;
        if (auto It = Named.find(Name); It != Named.end()) if (Blind) Ok = true; else if (Image I; Image::Load(Data, Size, I)) Set(It->second, std::move(I)), Ok = true;
        if (auto It = Shaped.find(Name); It != Shaped.end()) { Model& M = *Models[It->second]; if (Mesh New; Mesh::Load(Data, Size, New, Blind)) { M.Data = std::move(New), M.Hollow = Blind, M.Skins.clear(); for (size_t I = 0; I < M.Data.Pictures.size(); ++I) { int P = PictureOf(Name + "#" + std::to_string(I)); Set(P, std::move(M.Data.Pictures[I])), M.Skins.push_back(P); } M.Data.Pictures.clear(), M.Ready = Ok = true, ++M.Version; if (Loaded) Loaded(It->second); } }
        return Ok;
    }
    bool ProvidePixels(const std::string& Name, int Width, int Height, const uint8_t* Rgba) { Image I; I.Width = Width, I.Height = Height; if (Width <= 0 || Height <= 0 || Width > 8192 || Height > 8192) return false; if (Blind) return true; I.Data.assign(Rgba, Rgba + size_t(Width) * Height * 4), I.Check(), Set(PictureOf(Name), std::move(I)); return true; }
    void Set(int Id, Image I) { Picture& P = *Pictures[Id]; P.Width = I.Width, P.Height = I.Height, P.Clear = I.Clear, P.Data = std::move(I), P.Ready = true, ++P.Version; }
    size_t Bytes() const { size_t S = Text.Pixels.capacity(); for (auto& P : Pictures) S += P->Data.Data.capacity(); for (auto& M : Models) S += M->Data.Bytes(); return S; }
private:
    std::unordered_map<std::string, int> Named, Shaped;
    template <class T> int Slot(std::vector<std::unique_ptr<T>>& All, std::unordered_map<std::string, int>& Map, const std::string& Name, bool Ask) {
        if (Name.empty()) return 0;
        if (auto It = Map.find(Name); It != Map.end()) return It->second;
        int Id = (int)All.size(); All.push_back(std::make_unique<T>()), All[Id]->Name = Name, Map[Name] = Id; if (Ask && Request && Name.find('#') == Name.npos) Request(Name); return Id;
    }
};

} // namespace Frozen
