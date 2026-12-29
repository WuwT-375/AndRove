#pragma once
// Frozen Engine V1.1.0 - интерфейс для приложения на C++. Внутренности движка сюда не попадают, особые флаги сборки приложению не нужны.
// Всё вызывается из одного потока; рисование - из потока, где текущий контекст OpenGL ES 3.0
#include "../Source/Materials.hpp"
#include "../Source/Object.hpp"

struct lua_State;

namespace Frozen {

inline constexpr const char* Version = "1.1.0";

enum class Mode { Offline, Server, Client }; // Одиночная игра, сервер без картинки, клиент
struct Settings { Mode Kind = Mode::Offline; bool Scripts = true; size_t ScriptMemory = 64 << 20; int Threads = 0; bool Headless = false; }; // Threads: 0 - все ядра. Headless - без картинки (сервер всегда начинает так)
struct Hit { Ref<Instance> What; Vec3 Position, Normal; float Distance = 0; Material Kind = Material::Air; };
struct Usage { // Во что обходится каждая часть движка: миллисекунды последнего кадра и байты
    float Physics = 0, Scripts = 0, Network = 0, Terrain = 0, Render = 0, Whole = 0, Prepare = 0; /* Prepare - часть Render до первого вызова OpenGL */ size_t WorldBytes = 0, TerrainBytes = 0, SurfaceBytes = 0, ObjectBytes = 0, ScriptBytes = 0, NetworkBytes = 0, ContentBytes = 0, RenderBytes = 0, VideoBytes = 0; int Parts = 0, Awake = 0, Objects = 0, Draws = 0, Triangles = 0, PartsShown = 0;
};

class Engine {
public:
    explicit Engine(const Settings& S = {}); ~Engine(); Engine(const Engine&) = delete;

    // ---------- Кадр ----------
    void Step(float Elapsed);                                            // Скрипты, физика, сеть. Время - в секундах с прошлого вызова
    // ---------- Без картинки (headless): физика, столкновения, движение, скрипты и сеть работают как обычно, а рисование, тени, свет, интерфейс и картинки - нет ----------
    void SetHeadless(bool On);                                            // Можно переключать на ходу. Видеопамять освобождается при следующем Draw
    bool Headless() const;                                                // В сборке без графики (FrozenGraphics=OFF) всегда true
    void Advance(float Seconds, float Tick = 1 / 60.f);                   // Просчитать столько времени мира сразу, не дожидаясь настоящего
    void Loop(float Rate, const std::function<bool(float Elapsed)>& Each = {}); // Свой цикл: Rate шагов в секунду, пока Each возвращает true. Ждёт между шагами
    bool Draw(int Width, int Height, float Elapsed, unsigned Target = 0); // false - кадр не изменился, показывать нечего (буферы можно не менять местами). Target - номер FBO
    bool Snapshot(int Width, int Height, uint8_t* Rgba);                  // false - картинки нет (headless), буфер заполнен нулями. Кадр силами процессора, без OpenGL: превью карт, устройства без ES 3.0. Проще обычного: без теней, ламп и узоров
    void ContextLost();                                                  // Контекст OpenGL создан заново: видеопамять заполнится снова
    void Quality(float Scale, float FrameBudget = 0, bool Shadows = true, float Distance = 3000); // Доля разрешения мира 0.5..1; FrameBudget > 0 - подстраивать её под столько миллисекунд на кадр
    void InterfaceScale(float PixelsPerUnit);                            // Плотность экрана: 2-3 на телефонах

    // ---------- Объекты: те же классы и свойства, что видны скриптам ----------
    Ref<Instance> Create(std::string_view Class, Instance* Parent = nullptr);
    Instance* Service(std::string_view Name) const;                      // "Workspace", "Lighting", "ReplicatedStorage", "Players"...
    Instance* Workspace() const; Instance* LocalPlayer() const;
    void MoveMany(const std::vector<std::pair<Instance*, Frame>>& Parts); // Переставить тысячи частей одним вызовом
    bool RayCast(Vec3 From, Vec3 Way, Hit& Out, const std::vector<Instance*>& Ignore = {}) const;
    void Explode(Vec3 At, float Radius, float Force = 60, bool Dig = true);
    bool Fire(Instance& Event, const Values& Args, bool ToServer, Instance* Player = nullptr); // RemoteEvent: серверу или игроку (nullptr - всем). BindableEvent срабатывает на месте
    void SetOwner(Instance& Part, Instance* Player);                     // Кто считает физику части: игрок или сервер (nullptr)

    // ---------- Рельеф: клетка 4x4x4 ----------
    void FillBlock(const Frame& Place, Vec3 Size, Material What); void FillBall(Vec3 Center, float Radius, Material What); void FillCylinder(const Frame& Place, float Height, float Radius, Material What); void FillWedge(const Frame& Place, Vec3 Size, Material What);
    void WriteTerrain(int X, int Y, int Z, int SizeX, int SizeY, int SizeZ, const Material* Kinds, const float* Shares); // Клетки, порядок: X быстрее всех, потом Y, потом Z
    void Generate(Vec3 Center, Vec3 Size, unsigned Seed, float SeaLevel = 0); // Готовый остров с горами, пляжами и морем
    void ReadTerrain(int X, int Y, int Z, int SizeX, int SizeY, int SizeZ, Material* Kinds, float* Shares) const; void ClearTerrain();

    // ---------- Ресурсы: движок просит по имени, приложение отдаёт байты, когда они готовы ----------
    std::function<void(const std::string& Name)> OnRequest; bool Provide(const std::string& Name, const void* Data, size_t Size); bool ProvidePixels(const std::string& Name, int Width, int Height, const uint8_t* Rgba); bool AddFont(std::vector<uint8_t> File);
    static void SetImageDecoder(std::function<bool(const uint8_t*, size_t, int& Width, int& Height, std::vector<uint8_t>& Rgba)> Decode); // Для JPEG и WebP

    // ---------- Ввод ----------
    bool Touch(int Id, int Phase, float X, float Y);                     // Phase: 0 - начало, 1 - движение, 2 - конец. true - досталось интерфейсу
    void Key(const char* Name, bool Down); void Wheel(float Steps); void Look(float X, float Y); void Type(const std::string& Text, bool Whole = false); void Buttons(bool Show); void DefaultControls(bool On);
    std::function<void(bool Show, const std::string& Text)> OnKeyboard;  // Показать или спрятать экранную клавиатуру

    // ---------- Сеть: как доставлять пакеты, решает приложение ----------
    std::function<void(int Peer, const uint8_t*, size_t)> OnSend; void Receive(int Peer, const uint8_t* Data, size_t Size); void Connect(const std::string& Name, double UserId, const std::string& Pass = ""); void Disconnect(int Peer); bool Ready() const; float Lag(int Peer = 0) const;
    std::function<bool(int Peer, const std::string& Name, double UserId, const std::string& Pass)> OnAccept; std::function<void(bool Ok, const std::string& Why)> OnJoined;
    Instance* Join(double UserId, const std::string& Name);              // Без сети: местный игрок с персонажем
    bool Listen(int Port); bool Dial(const std::string& Host, int Port, const std::string& Name, double UserId, const std::string& Pass = ""); // Готовый транспорт UDP вместо OnSend и Receive: сервер ждёт игроков, клиент подключается

    // ---------- Скрипты Luau ----------
    bool Run(const std::string& Source, const std::string& Name = "команда"); void Bind(lua_State* Own); // Bind - добавить всё API в машину приложения вместо встроенной
    std::function<void(const std::string& Text, int Level)> OnPrint;     // Level: 0 - print, 1 - warn, 2 - ошибка

    std::vector<uint8_t> Save() const; bool Load(const void* Data, size_t Size); // Карта целиком, вместе с рельефом
    Usage Report() const; class Game& Raw();                             // Raw - внутренний объект для тех, кому мало этого списка (нужен Source/Game.hpp)
private:
    struct Core; std::unique_ptr<Core> C;
};

} // namespace Frozen
