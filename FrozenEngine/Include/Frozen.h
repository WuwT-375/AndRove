#ifndef FROZEN_H
#define FROZEN_H
/* Frozen Engine V1.1.0 - интерфейс на чистом C: для любого языка, который умеет вызывать функции C. Всё - из одного потока, рисование - из потока с контекстом OpenGL ES 3.0 */
#include <stddef.h>
#include <stdint.h>
#ifdef _WIN32
#define FrozenApi __declspec(dllexport)
#else
#define FrozenApi __attribute__((visibility("default")))
#endif
#ifdef __cplusplus
extern "C" {
#endif

typedef struct FrozenEngine FrozenEngine;
typedef struct FrozenObject FrozenObject; /* Узел дерева. Полученный узел держит объект живым, пока его не отпустит FrozenRelease */
enum { FrozenOffline, FrozenServer, FrozenClient };
enum { FrozenNil, FrozenFlag, FrozenNumber, FrozenText, FrozenVector, FrozenColor, FrozenPoint, FrozenPlace, FrozenDim, FrozenDim2, FrozenChoice, FrozenInstance };
typedef struct { int Kind; double Number; const char* Text; float Data[7]; FrozenObject* Object; } FrozenValue; /* Flag и Number - в Number, пункт перечисления - именем в Text, положение - X Y Z и кватернион в Data */
typedef struct {
    void* User;
    void (*Send)(void* User, int Peer, const uint8_t* Data, size_t Size);
    void (*Request)(void* User, const char* Name);
    void (*Print)(void* User, const char* Text, int Level);
    int (*Accept)(void* User, int Peer, const char* Name, double UserId, const char* Pass);
    void (*Joined)(void* User, int Ok, const char* Why);
    void (*Keyboard)(void* User, int Show, const char* Text);
} FrozenCallbacks;

FrozenApi const char* FrozenVersion(void);
FrozenApi FrozenEngine* FrozenCreate(int Mode, const FrozenCallbacks* Callbacks);
FrozenApi FrozenEngine* FrozenCreateHeadless(int Mode, const FrozenCallbacks* Callbacks); /* Без картинки с самого начала. FrozenServer такой и так */
FrozenApi void FrozenDestroy(FrozenEngine* Engine);
FrozenApi void FrozenSetHeadless(FrozenEngine* Engine, int On);
FrozenApi int FrozenIsHeadless(FrozenEngine* Engine);
FrozenApi void FrozenAdvance(FrozenEngine* Engine, float Seconds); /* Просчитать столько времени мира сразу */
FrozenApi void FrozenStep(FrozenEngine* Engine, float Elapsed);
FrozenApi int FrozenDraw(FrozenEngine* Engine, int Width, int Height, float Elapsed, unsigned Target);
FrozenApi int FrozenSnapshot(FrozenEngine* Engine, int Width, int Height, unsigned char* Rgba); /* Кадр без OpenGL, на процессоре */
FrozenApi void FrozenContextLost(FrozenEngine* Engine);
FrozenApi void FrozenQuality(FrozenEngine* Engine, float Scale, float FrameBudget, int Shadows, float Distance);
FrozenApi void FrozenInterfaceScale(FrozenEngine* Engine, float PixelsPerUnit);

FrozenApi FrozenObject* FrozenNew(FrozenEngine* Engine, const char* Class, FrozenObject* Parent);
FrozenApi FrozenObject* FrozenService(FrozenEngine* Engine, const char* Name);
FrozenApi FrozenObject* FrozenFind(FrozenObject* Object, const char* Name, int Deep);
FrozenApi int FrozenChildren(FrozenObject* Object, FrozenObject** Out, int Room); /* Возвращает, сколько всего детей */
FrozenApi int FrozenSetParent(FrozenObject* Object, FrozenObject* Parent);
FrozenApi int FrozenSet(FrozenObject* Object, const char* Name, const FrozenValue* Value); /* 1 - записано, 0 - тип не подошёл или ничего не изменилось */
FrozenApi int FrozenGet(FrozenObject* Object, const char* Name, FrozenValue* Out);         /* Text живёт до следующего FrozenGet */
FrozenApi int FrozenListen(FrozenObject* Object, const char* Event, void (*Call)(void* User, int Count, const FrozenValue* Values), void* User);
FrozenApi FrozenObject* FrozenClone(FrozenObject* Object);
FrozenApi void FrozenRemove(FrozenObject* Object);
FrozenApi void FrozenRelease(FrozenObject* Object);

FrozenApi void FrozenFillBall(FrozenEngine* Engine, float X, float Y, float Z, float Radius, const char* Material);
FrozenApi void FrozenFillBlock(FrozenEngine* Engine, const float Place[7], float SizeX, float SizeY, float SizeZ, const char* Material);
FrozenApi void FrozenExplode(FrozenEngine* Engine, float X, float Y, float Z, float Radius, float Force, int Dig);
FrozenApi int FrozenRayCast(FrozenEngine* Engine, const float From[3], const float Way[3], FrozenObject** What, float Position[3], float Normal[3]);
FrozenApi int FrozenProvide(FrozenEngine* Engine, const char* Name, const void* Data, size_t Size);
FrozenApi int FrozenProvidePixels(FrozenEngine* Engine, const char* Name, int Width, int Height, const uint8_t* Rgba);

FrozenApi int FrozenTouch(FrozenEngine* Engine, int Id, int Phase, float X, float Y);
FrozenApi void FrozenKey(FrozenEngine* Engine, const char* Name, int Down);
FrozenApi void FrozenType(FrozenEngine* Engine, const char* Text, int Whole);

FrozenApi void FrozenReceive(FrozenEngine* Engine, int Peer, const uint8_t* Data, size_t Size);
FrozenApi void FrozenConnect(FrozenEngine* Engine, const char* Name, double UserId, const char* Pass);
FrozenApi void FrozenDisconnect(FrozenEngine* Engine, int Peer);
FrozenApi void FrozenJoin(FrozenEngine* Engine, double UserId, const char* Name);

FrozenApi int FrozenRun(FrozenEngine* Engine, const char* Source, const char* Name);
FrozenApi void FrozenBindLuau(FrozenEngine* Engine, void* LuaState);
FrozenApi size_t FrozenSave(FrozenEngine* Engine, void* Out, size_t Room); /* Возвращает нужный размер */
FrozenApi int FrozenLoad(FrozenEngine* Engine, const void* Data, size_t Size);

#ifdef __cplusplus
}
#endif
#endif
