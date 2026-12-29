# Как встраивать

Все вызовы - из одного потока, того же, где рисование. На Android это поток `FrozenView`, попасть в него можно через `Post`.

## Kotlin

```kotlin
private lateinit var View: FrozenView                      // Поле Activity

View = FrozenView(this) { Core ->                          // Движок готов, это поток рисования
    Core.OnRequest = { Name -> View.Post { it.Provide(Name, assets.open(Name).readBytes()) } } // Нужен файл
    Core.FillBlock(CFrame(Vector3(0f, -8f, 0f)), Vector3(512f, 16f, 512f), Material.Grass)
    val Box = Core.Workspace.Add("Part", "Size" to Vector3(4f, 4f, 4f), "Position" to Vector3(0f, 20f, 0f), "Material" to "Ice")
    Box.On("Touched") { Args -> println(Args[0]) }
    Core.Join(1.0, "Игрок")                                // Одиночная игра
    Core.Run("print('Привет из Luau', workspace.Part.Position)")
}
setContentView(View)   // И View.Pause(), View.Resume(), View.Close() в onPause, onResume, onDestroy
```

Свойства - через `Node["Имя"]`, события - через `On`. Имена те же, что в скриптах.

## C++

```cpp
#include "Frozen.hpp"
Frozen::Engine E;                                     // Settings: Offline, Server или Client, предел памяти скриптов, число потоков
auto Box = E.Create("Part", E.Workspace()); Box->Set("Size", Frozen::Vec3{4, 4, 4}); Box->Set("Material", "Ice");
E.Generate({0, 0, 0}, {2048, 150, 2048}, 320);        // Остров с горами и морем
for (;;) { E.Step(Dt); if (E.Draw(Width, Height, Dt)) SwapBuffers(); } // false - кадр не изменился, показывать нечего
```

`Frozen.h` даёт то же самое на чистом C.

## Без картинки (headless)

Физика, столкновения, движение, скрипты, сеть и луч `RayCast` работают как обычно. Не делается ничего для глаз: рисование, тени, свет, сетки рельефа, раскладка интерфейса, шрифты, картинки, камера и кнопки на экране. Сервер (`Mode::Server`) начинает так сам.

| Что | C++ | Kotlin | C |
|---|---|---|---|
| Включить сразу | `Settings::Headless` | `Engine(Mode.Offline, true)` | `FrozenCreateHeadless` |
| Переключить на ходу | `SetHeadless(On)` | `Headless = On` | `FrozenSetHeadless` |
| Узнать | `Headless()` | `Headless` | `FrozenIsHeadless` |
| Просчитать время мира сразу | `Advance(Seconds)` | `Advance(Seconds)` | `FrozenAdvance` |
| Свой цикл с заданным темпом | `Loop(Rate, Each)` | `FrozenHeadless` | - |

```cpp
Frozen::Settings S; S.Headless = true; Frozen::Engine E(S);
E.Advance(60);                                       // Минута мира без ожидания
E.Loop(60, [&](float) { return !Stop; });            // Дальше - в настоящем времени
```

```kotlin
val Server = FrozenHeadless(Mode.Server, Rate = 60) { Core -> Core.Run(World); Core.Listen(7777) } // Свой поток, экран не нужен
Server.Post { println(it.Report()) }                 // Всё остальное - через Post
Server.close()
```

- `Draw` и `Snapshot` возвращают `false`, `RenderStepped` не срабатывает.
- При выключении картинки модели и изображения выбрасываются, при включении движок просит их снова через `OnRequest`. От модели без картинки остаётся форма для столкновений.
- Видеопамять освобождается при первом `Draw` после переключения: ему нужен поток с контекстом OpenGL. `FrozenView` делает это сам.
- Без картинки `FrozenView` показывает последний кадр.
- `FrozenHeadless` не продлевает жизнь приложению: чтобы считать мир в фоне Android, нужен свой foreground service.
- Сборка `-DFrozenGraphics=OFF` всегда без картинки и не связывается с OpenGL.

## Своя виртуальная машина Luau

По умолчанию движок создаёт свою. Если в приложении она уже есть, вызовите `E.Bind(L)` до `luaL_sandbox`: в ней появятся `game`, `workspace`, `Instance`, `Vector3`, `task` и остальное.

**Важно:** при компиляции своих скриптов передайте в `lua_CompileOptions::mutableGlobals` список `game, Game, workspace, Workspace, script, shared, _G`. Иначе Luau прочитает `workspace.Дверь` один раз при загрузке и запомнит навсегда.

Собирайте приложение и движок с одной версией Luau: задайте папку через `-DFrozenLuauPath`.

## Скрипты

Классы, свойства и события названы как в Roblox. Куда что класть:

| Где | Что |
|---|---|
| `ServerScriptService`, `Workspace` | `Script`: работает на сервере и в одиночной игре |
| `StarterPlayer` | `LocalScript`: копируется каждому игроку в `PlayerScripts` |
| `StarterGui` | интерфейс и его `LocalScript` |
| `ReplicatedStorage` | `RemoteEvent`, `ModuleScript` и всё, что видят обе стороны |
| `ServerStorage` | видит только сервер |

Отличия от Roblox:

- `workspace:BulkMoveTo(Части, Места)` - тысячи частей одним вызовом.
- `workspace:Explode(Место, Радиус, Сила, Копать)` - взрыв, который роет рельеф.
- `workspace.Terrain:Generate(Центр, Размер, Зерно, УровеньМоря)` и `GetHeight(X, Z)`.
- `Slipperiness`, `Bounce`, `Density`, `GravityEnabled` - прямо у части.
- `MeshId`, `Texture`, `Image` - имена файлов. Движок просит их через `OnRequest`, приложение отдаёт PNG, GLB или OBJ, а на Android ещё JPEG и WebP.
- `CollisionGroup` - число от 0 до 31.

## Мир у клиента

Главный - сервер. Он рассылает объекты, свойства, рельеф и движение. Всё, что меняет `LocalScript`, остаётся только у этого игрока: и части, и рельеф, и интерфейс. Серверу клиент может сказать что-то лишь через `RemoteEvent`, а двигать - только своего персонажа и то, что сервер ему отдал через `SetNetworkOwner`. Слишком быстрые перемещения сервер отклоняет.

Если сервер позже изменит то же свойство, его значение заменит местное.

Доставку пакетов выбираете вы:

- готовый UDP: `E.Listen(7777)` на сервере и `E.Dial("адрес", 7777, "Имя", Номер)` на клиенте;
- свой канал: `OnSend` отдаёт пакет, `Receive` принимает. Терять и путать пакеты можно.

`OnAccept` решает, кого пускать.

Украшения, которые двигаются каждый кадр, лучше крутить местным скриптом: 600 частей, которые двигает сервер, стоят каждому игроку 51 КБ/с.

## Рельеф

Клетка 4x4x4. Твёрдые материалы: `Grass, LeafyGrass, Ground, Mud, Sand, Sandstone, Rock, Slate, Limestone, Basalt, CrackedLava, Snow, Ice, Glacier, Salt, Pavement, Asphalt, Concrete, Cobblestone, Brick, WoodPlanks` и ещё 12. Вода (`Water`) не твёрдая: лёгкое в ней всплывает, плотное тонет.

`FillBlock`, `FillBall`, `FillCylinder`, `FillWedge`, `ReplaceMaterial`, `ReadVoxels`, `WriteVoxels`, `Clear`. Материал `Air` копает.

## Качество

`Quality(Scale, FrameBudget, Shadows, Distance)`: доля разрешения мира, сколько миллисекунд можно тратить на кадр (0 - не подстраивать), тени, дальность. Интерфейс всегда рисуется в полном разрешении.
