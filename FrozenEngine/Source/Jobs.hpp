#pragma once
#include <algorithm>
#include <atomic>
#include <cstdint>
#include <thread>
#include <vector>
#if defined(__x86_64__) || defined(_M_X64)
#include <immintrin.h>
#endif

namespace Frozen {

class JobPool { // Общий пул для физики и рендера. После задания потоки ~50 мкс ждут следующее активно, затем засыпают. Run вызывается из одного потока
public:
    static JobPool& Shared() { static JobPool Pool(std::clamp((int)std::thread::hardware_concurrency(), 1, 16) - 1); return Pool; }
    explicit JobPool(int Extra) { for (int I = 0; I < Extra; ++I) Threads.emplace_back([this, I] { Loop(I); }); }
    ~JobPool() { Quit = true, ++Epoch, Epoch.notify_all(); for (auto& T : Threads) T.join(); }
    int Size(int Limit) const { return std::min((int)Threads.size() + 1, Limit ? Limit : 1000); } // Сколько потоков будет работать
    template <class Fn> void Run(int Total, int Limit, const Fn& Do) { // Do(0..Total-1), не больше Limit потоков (0 - все)
        int Extra = std::min({(int)Threads.size(), Limit ? Limit - 1 : 1000, Total - 1});
        if (Extra <= 0) { for (int I = 0; I < Total; ++I) Do(I); return; }
        Job = &Do, Call = [](const void* J, int I) { (*(const Fn*)J)(I); }, Count = Total, Helpers = Extra, Next = 0, Busy = (int)Threads.size();
        ++Epoch, Epoch.notify_all(), Work();
        Await([&] { return Busy == 0; });
        for (int B; (B = Busy);) Busy.wait(B);
    }
    static void Pause() {
#if defined(__x86_64__) || defined(_M_X64)
        _mm_pause();
#elif defined(__aarch64__) && defined(__GNUC__)
        __asm__ volatile("isb");
#endif
    }
private:
    std::vector<std::thread> Threads;
    const void* Job = nullptr; void (*Call)(const void*, int) = nullptr;
    int Count = 0, Helpers = 0;
    alignas(64) std::atomic<int> Next{0};
    alignas(64) std::atomic<int> Busy{0};
    alignas(64) std::atomic<uint32_t> Epoch{0};
    std::atomic<bool> Quit{false};
    template <class Fn> static void Await(Fn Ready) {
        for (int I = 0; I < 1500 && !Ready(); ++I) Pause();
    }
    void Work() { for (int I; (I = Next++) < Count;) Call(Job, I); }
    void Loop(int Index) {
        for (uint32_t Seen = 0;;) {
            Await([&] { return Epoch != Seen; });
            Epoch.wait(Seen), ++Seen;
            if (Quit) return;
            if (Index < Helpers) Work();
            if (--Busy == 0) Busy.notify_one();
        }
    }
};

struct Gauge : std::atomic<int> { // Счётчик, который копируется вместе с владельцем
    using atomic::operator=;
    Gauge(int V = 0) : atomic(V) {}
    Gauge(const Gauge& B) : atomic(B.load()) {}
    Gauge& operator=(const Gauge& B) { store(B.load()); return *this; }
};

// Команда потоков, которая вместе проходит цепочку циклов. В каждом цикле поток сначала берёт свою часть - её данные уже в кэше его ядра, - а потом помогает отставшим
class Team {
public:
    explicit Team(int Size) : Size(std::min(Size, 16)) {}
    struct Member {
        Team& Crew; int Me; uint32_t Turn = 0; int64_t Goal = 0;
        Member(Team& Crew, int Me) : Crew(Crew), Me(Me) {}
        template <class Fn> void Once(Fn&& Do) { Each(1, 1, [&](int, int) { Do(); }); } // Кто-то один, остальные ждут
        template <class Fn> void Each(int Total, int Chunk, Fn&& Do, bool Whole = false) { // Do(От, До) порциями по Chunk. Возврат - когда готовы все порции. Whole - не делить: порядок важен
            if (Total <= 0) return;
            if (Crew.Size == 1) { Do(0, Total); return; }
            ++Turn, Goal += Total; int Parts = Whole || Total <= Chunk ? 1 : Crew.Size, Made = 0;
            if (Parts == 1 && Me) for (int I = 0; I < 200 && uint32_t(Crew.Lanes[0].Next.load(std::memory_order_acquire) >> 32) < Turn; ++I) JobPool::Pause(); // Неделимую работу уступаем первому потоку: её данные у него
            for (int K = 0; K < Parts; ++K) {
                int Home = (Me + K) % Parts, From = int(int64_t(Total) * Home / Parts), To = int(int64_t(Total) * (Home + 1) / Parts), Step = Whole ? Total : std::max(Chunk, (To - From + 1) / 2); auto& Next = Crew.Lanes[Home].Next;
                for (uint64_t Seen = Next.load(std::memory_order_acquire);;) { // В старших битах номер цикла, в младших - следующая порция
                    uint32_t Stage = uint32_t(Seen >> 32); int At = Stage == Turn ? (int)(uint32_t)Seen : From;
                    if (Stage > Turn || At >= To) break;
                    int End = std::min(At + Step, To);
                    if (!Next.compare_exchange_weak(Seen, uint64_t(Turn) << 32 | (uint32_t)End, std::memory_order_acq_rel, std::memory_order_acquire)) continue;
                    Do(At, End), Made += End - At, Seen = Next.load(std::memory_order_acquire);
                }
            }
            if (Made) Crew.Done.fetch_add(Made, std::memory_order_acq_rel);
            for (int Spin = 0; Crew.Done.load(std::memory_order_acquire) < Goal; ++Spin) if (Spin < 4000) JobPool::Pause(); else std::this_thread::yield();
        }
    };
private:
    struct alignas(64) Lane { std::atomic<uint64_t> Next{0}; };
    Lane Lanes[16]; alignas(64) std::atomic<int64_t> Done{0}; int Size;
};

} // namespace Frozen
