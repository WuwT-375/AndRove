#pragma once
#include "Value.hpp"
#include <functional>
#include <unordered_map>

namespace Frozen {

class Game; class Instance; struct ClassInfo;

class Signal { // Событие. Подписываться и отписываться можно прямо во время срабатывания
    struct Link { std::function<void(const Values&)> Do; bool Once = false, Live = true; };
    std::vector<std::shared_ptr<Link>> Links; int Depth = 0; bool Dirty = false;
public:
    struct Handle { std::weak_ptr<Link> L; bool Connected() const { auto P = L.lock(); return P && P->Live; } void Disconnect() { if (auto P = L.lock()) P->Live = false, P->Do = nullptr; } };
    Handle Connect(std::function<void(const Values&)> Do, bool Once = false) { auto L = std::make_shared<Link>(Link{std::move(Do), Once}); Links.push_back(L); return {L}; }
    bool Empty() const { for (auto& L : Links) if (L->Live) return false; return true; }
    void Fire(const Values& V = {}) {
        ++Depth; for (size_t I = 0, N = Links.size(); I < N; ++I) { auto L = Links[I]; if (!L->Live) { Dirty = true; continue; } if (L->Once) L->Live = false, Dirty = true; auto Do = L->Do; if (Do) Do(V); } // Копия: обработчик может отписаться изнутри себя
        if (!--Depth && Dirty) std::erase_if(Links, [](auto& L) { return !L->Live; }), Dirty = false;
    }
    void Clear() { for (auto& L : Links) L->Live = false, L->Do = nullptr; Dirty = true; }
};

struct Property { // Свойство класса: через эту таблицу с ним работают скрипты, сеть, сохранение и приложение
    enum : uint8_t { ReadOnly = 1, Local = 2, Motion = 4, Hidden = 8 }; // Local - не передаётся по сети, Motion - передаётся снимками движения, Hidden - не видно скриптам
    const char* Name; Kind Type; uint8_t Flags; std::function<Value(const Instance&)> Get; std::function<bool(Instance&, const Value&)> Set; int Enum = -1;
};
struct ClassInfo {
    const char* Name; const char* BaseName; Instance* (*Make)(const ClassInfo&); bool Creatable; std::vector<Property> Own; std::vector<const char*> Events;
    const ClassInfo* Base = nullptr; int Id = 0; std::vector<const Property*> All = {}; std::unordered_map<std::string_view, int> Index = {};
    bool Is(std::string_view N) const { for (auto* C = this; C; C = C->Base) if (N == C->Name) return true; return false; }
    bool Is(const ClassInfo* B) const { for (auto* C = this; C; C = C->Base) if (C == B) return true; return false; }
    bool HasEvent(std::string_view N) const { for (auto* C = this; C; C = C->Base) for (auto* E : C->Events) if (N == E) return true; return false; }
};
const std::vector<ClassInfo>& Classes(); // Все классы, базовые раньше производных
const ClassInfo* FindClass(std::string_view Name);

class Instance { // Узел дерева объектов
public:
    const ClassInfo& Class; Game* Host = nullptr; std::string Name; uint32_t Id = 0; uint64_t Dirty = 0; // Id - номер для сети: 0 - объект создан локально и по сети не ходит. Dirty - изменившиеся свойства
    bool Live = false, World = false, Dead = false; // В дереве игры, внутри Workspace, уничтожен
    explicit Instance(const ClassInfo& C) : Class(C), Name(C.Name) {} virtual ~Instance() { for (Weak *W = Watch, *N; W; W = N) N = W->Next, W->P = nullptr, W->Prev = W->Next = nullptr; } Instance(const Instance&) = delete;
    void Hold() { ++Count; } void Release() { if (!--Count) delete this; }
    bool IsA(std::string_view N) const { return Class.Is(N); }

    // ---------- Свойства ----------
    int IndexOf(std::string_view N) const { auto It = Class.Index.find(N); return It == Class.Index.end() ? -1 : It->second; }
    Value GetAt(int I) const { return Class.All[I]->Get(*this); }
    bool SetAt(int I, const Value& V) { const Property& P = *Class.All[I]; if (P.Flags & Property::ReadOnly || !P.Set || !P.Set(*this, V)) return false; Changed(I); return true; } // false - тип не подошёл, свойство только для чтения или ничего не изменилось
    Value Get(std::string_view N) const { int I = IndexOf(N); return I < 0 ? Value{} : GetAt(I); }
    bool Set(std::string_view N, const Value& V) { int I = IndexOf(N); return I >= 0 && SetAt(I, V); }
    template <class T> T As(std::string_view N, T Else = {}) const { Value V = Get(N); if constexpr (std::is_same_v<T, float> || std::is_same_v<T, int>) { auto* P = std::get_if<double>(&V); return P ? T(*P) : Else; } else { auto* P = std::get_if<T>(&V); return P ? *P : Else; } }
    void Changed(int I); // Сообщить о смене свойства: сигналы и сеть
    Value Attribute(const std::string& N) const { for (auto& [K, V] : Extra) if (K == N) return V; return {}; }
    void SetAttribute(const std::string& N, const Value& V);
    std::vector<std::pair<std::string, Value>> Extra; // Атрибуты

    // ---------- Дерево ----------
    Instance* Parent() const { return Above; }
    const std::vector<Ref<Instance>>& Children() const { return Below; }
    bool SetParent(Instance* To);
    Instance* Find(std::string_view N, bool Deep = false) const { for (auto& C : Below) if (C->Name == N) return C.Get(); if (Deep) for (auto& C : Below) if (auto* F = C->Find(N, true)) return F; return nullptr; }
    Instance* FindOf(std::string_view ClassName, bool Deep = false) const { for (auto& C : Below) if (C->IsA(ClassName)) return C.Get(); if (Deep) for (auto& C : Below) if (auto* F = C->FindOf(ClassName, true)) return F; return nullptr; }
    template <class Fn> void Walk(Fn&& Do) { Do(*this); for (size_t I = 0; I < Below.size(); ++I) { Ref<Instance> C = Below[I]; C->Walk(Do); } } // Сам объект и все потомки
    bool Inside(const Instance* A) const { for (auto* P = Above; P; P = P->Above) if (P == A) return true; return false; }
    std::string Path() const { return Above && Above->Above ? Above->Path() + "." + Name : Name; }
    Ref<Instance> Clone() const;
    void Destroy();
    void ClearChildren() { while (!Below.empty()) { Ref<Instance> C = Below.back(); C->Destroy(); if (!Below.empty() && Below.back() == C) Below.pop_back(); } }

    // ---------- События ----------
    Signal& On(std::string_view Event) { for (auto& [N, S] : Events) if (N == Event) return *S; Events.push_back({std::string(Event), std::make_unique<Signal>()}); Listened(Event); return *Events.back().second; }
    void Fire(std::string_view Event, const Values& V = {}) { Ref<Instance> Self = this; for (size_t I = 0; I < Events.size(); ++I) if (Events[I].first == Event) { Signal* S = Events[I].second.get(); S->Fire(V); return; } }
    bool Heard(std::string_view Event) const { for (auto& [N, S] : Events) if (N == Event) return !S->Empty(); return false; }

    // ---------- Для наследников ----------
    virtual void Listened(std::string_view) {}      // На событие впервые подписались
    virtual void Scoped(bool, bool) {}              // Объект попал в дерево игры или в Workspace либо покинул их. Прошлые значения Live и World
    virtual void Adopted(Instance&, bool) {}        // Добавили (true) или убрали прямого потомка
    virtual void Copy(const Instance&) {}           // Clone: перенести то, чего нет в свойствах
private:
    friend class Game; friend class Weak; int Count = 0; Weak* Watch = nullptr; Instance* Above = nullptr; // Watch - слабые ссылки на этот объект
    std::vector<Ref<Instance>> Below; std::vector<std::pair<std::string, std::unique_ptr<Signal>>> Events;
    void Rescope();
};
inline void Weak::Bind(Instance* I) { P = I; if (I) { Next = I->Watch, Prev = nullptr; if (Next) Next->Prev = this; I->Watch = this; } }
inline void Weak::Free() { if (P) { if (Prev) Prev->Next = Next; else P->Watch = Next; if (Next) Next->Prev = Prev; } P = nullptr, Prev = Next = nullptr; }

} // namespace Frozen
