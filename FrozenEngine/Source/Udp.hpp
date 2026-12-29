#pragma once
#include <cstdint>
#include <cstring>
#include <map>
#include <random>
#include <string>
#include <vector>
#ifdef _WIN32
#include <winsock2.h>
#include <ws2tcpip.h>
#else
#include <arpa/inet.h>
#include <fcntl.h>
#include <netdb.h>
#include <sys/socket.h>
#include <unistd.h>
#endif

namespace Frozen {

// Простой транспорт для тех, у кого нет своего. Пакет данных несёт метку, выданную сервером на этот адрес: подделать чужой адрес или завалить сервер "полупустыми" соединениями нельзя.
// Содержимое не шифруется: для паролей и денег нужен TLS или свой защищённый канал
class Udp {
public:
    Udp() = default; Udp(const Udp&) = delete; ~Udp() { Close(); }
    bool Listen(int Port) { if (!Open(Port)) return false; Server = true; std::random_device R; for (auto& K : Secret) K = uint64_t(R()) << 32 | R(); return true; } // Сервер
    bool Dial(const std::string& Host, int Port) { // Клиент. Имя узла ищется сразу, поэтому вызывать лучше не из потока рисования
        addrinfo H{}, *A = nullptr; H.ai_family = AF_INET, H.ai_socktype = SOCK_DGRAM; Start(); if (getaddrinfo(Host.c_str(), std::to_string(Port).c_str(), &H, &A) || !A) return false; std::memcpy(&To, A->ai_addr, sizeof(To)), freeaddrinfo(A); std::random_device R; Nonce = uint64_t(R()) << 32 | R(), Token = 0, Server = false; return Open(0);
    }
    void Close() { if (Socket >= 0) {
#ifdef _WIN32
        closesocket(Socket);
#else
        ::close((int)Socket);
#endif
        } Socket = -1, Peers.clear(), Known.clear(); }
    bool Alive() const { return Socket >= 0; }
    void Send(int Peer, const uint8_t* D, size_t N) { // Данные игроку (клиенту - серверу)
        if (Socket < 0 || N > 1400) return; if (!Server) { if (!Token) { if (Held.size() < 64) Held.push_back({D, D + N}); return; } Post(To, 'D', Token, D, N); } else if (auto It = Peers.find(Peer); It != Peers.end()) Post(It->second, 'D', Stamp(It->second), D, N);
    }
    template <class Fn> void Poll(double Now, Fn&& Got) { // Принять всё, что пришло: Got(игрок, данные, размер)
        if (Socket < 0) return; if (!Server && !Token && Now - Asked > .25) { Asked = Now; uint8_t P[1000] = {}; Post(To, 'Q', Nonce, P, sizeof(P)); } // Просьба намеренно длинная, а ответ короткий: через сервер нельзя усилить атаку
        uint8_t B[1500]; for (int I = 0; I < 4096; ++I) {
            sockaddr_in A{}; socklen_t L = sizeof(A); auto N = recvfrom(Socket, (char*)B, sizeof(B), 0, (sockaddr*)&A, &L); if (N < 0) break; if (N < 9) continue; uint64_t K; std::memcpy(&K, B + 1, 8);
            if (Server) { if (B[0] == 'Q' && N >= 1000) { uint64_t S = Stamp(A); Post(A, 'C', K, (uint8_t*)&S, 8); continue; } if (B[0] != 'D' || K != Stamp(A)) continue; uint64_t Id = uint64_t(A.sin_addr.s_addr) << 16 | A.sin_port; auto It = Known.find(Id); if (It == Known.end()) { if (Known.size() > 4096) continue; It = Known.emplace(Id, ++Last).first, Peers[Last] = A; } Got(It->second, B + 9, size_t(N - 9)); }
            else { if (A.sin_addr.s_addr != To.sin_addr.s_addr || A.sin_port != To.sin_port) continue; if (B[0] == 'C' && K == Nonce && N >= 17 && !Token) { std::memcpy(&Token, B + 9, 8); for (auto& H : Held) Post(To, 'D', Token, H.data(), H.size()); Held.clear(); } else if (B[0] == 'D' && K == Token && Token) Got(0, B + 9, size_t(N - 9)); }
        }
    }
    void Forget(int Peer) { auto It = Peers.find(Peer); if (It == Peers.end()) return; Known.erase(uint64_t(It->second.sin_addr.s_addr) << 16 | It->second.sin_port), Peers.erase(It); }
private:
    int64_t Socket = -1; bool Server = false; uint64_t Secret[2] = {}, Token = 0, Nonce = 0; double Asked = -1; int Last = 0; sockaddr_in To{}; std::map<int, sockaddr_in> Peers; std::map<uint64_t, int> Known; std::vector<std::vector<uint8_t>> Held;
    static void Start() {
#ifdef _WIN32
        static bool Once = [] { WSADATA D; return !WSAStartup(MAKEWORD(2, 2), &D); }(); (void)Once;
#endif
    }
    bool Open(int Port) {
        Start(), Close(); Socket = (int64_t)::socket(AF_INET, SOCK_DGRAM, 0); if (Socket < 0) return false; int Big = 1 << 20; setsockopt(Socket, SOL_SOCKET, SO_RCVBUF, (const char*)&Big, sizeof(Big)), setsockopt(Socket, SOL_SOCKET, SO_SNDBUF, (const char*)&Big, sizeof(Big)); sockaddr_in A{}; A.sin_family = AF_INET, A.sin_port = htons((uint16_t)Port); if (bind(Socket, (sockaddr*)&A, sizeof(A))) { Close(); return false; }
#ifdef _WIN32
        u_long On = 1; ioctlsocket(Socket, FIONBIO, &On);
#else
        fcntl((int)Socket, F_SETFL, O_NONBLOCK);
#endif
        return true;
    }
    uint64_t Stamp(const sockaddr_in& A) const { // SipHash-1-3 от адреса и секрета сервера
        uint64_t M = uint64_t(A.sin_addr.s_addr) << 16 | A.sin_port, V0 = Secret[0] ^ 0x736f6d6570736575ull, V1 = Secret[1] ^ 0x646f72616e646f6dull, V2 = Secret[0] ^ 0x6c7967656e657261ull, V3 = Secret[1] ^ 0x7465646279746573ull; auto Rot = [](uint64_t X, int B) { return X << B | X >> (64 - B); };
        auto Round = [&] { V0 += V1, V1 = Rot(V1, 13), V1 ^= V0, V0 = Rot(V0, 32), V2 += V3, V3 = Rot(V3, 16), V3 ^= V2, V0 += V3, V3 = Rot(V3, 21), V3 ^= V0, V2 += V1, V1 = Rot(V1, 17), V1 ^= V2, V2 = Rot(V2, 32); }; V3 ^= M, Round(), V0 ^= M, V3 ^= 8ull << 56, Round(), V0 ^= 8ull << 56, V2 ^= 0xff; Round(), Round(), Round(); uint64_t H = V0 ^ V1 ^ V2 ^ V3; return H ? H : 1;
    }
    void Post(const sockaddr_in& A, char Kind, uint64_t Key, const uint8_t* D, size_t N) { uint8_t B[1500]; B[0] = (uint8_t)Kind, std::memcpy(B + 1, &Key, 8), std::memcpy(B + 9, D, N); sendto(Socket, (const char*)B, int(N + 9), 0, (const sockaddr*)&A, sizeof(A)); }
};

} // namespace Frozen
