#pragma once

namespace Frozen::Shaders {

// Общая часть: параметры кадра, свет, тени, туман. Цвета считаются в линейном пространстве, на выходе корень вместо гаммы 2.2
inline const char* Head = R"(#version 300 es
precision highp float; precision highp int; precision highp sampler2D; precision mediump sampler2DArray; precision highp sampler2DShadow; precision highp usampler2D;
layout(std140) uniform Frame { mat4 View; mat4 Shade0; mat4 Shade1; vec4 Eye; vec4 Front; vec4 SunWay; vec4 SunTint; vec4 SkyTint; vec4 EarthTint; vec4 FogTint; vec4 FogAt; vec4 Screen; vec4 Extra; vec4 Water; vec4 SkyTop; vec4 LampAt[64]; vec4 LampTint[64]; vec4 LampWay[64]; };
layout(std140) uniform Kinds { vec4 KindTint[40]; vec4 KindLook[40]; };
vec3 Turn(vec4 Q, vec3 V) { return V + 2.0 * cross(Q.xyz, cross(Q.xyz, V) + Q.w * V); }
)";
inline const char* Light = R"(
uniform sampler2DShadow Shadow; uniform sampler2DArray Patterns; uniform highp usampler2D Lamps; out vec4 Out;
float Shaded(vec3 P, vec3 N, float Nl) {
    if (Extra.x < 0.5) return 1.0;
    vec3 Q = P + N * (0.06 + 0.25 * (1.0 - Nl)); vec3 A = (Shade0 * vec4(Q, 1.0)).xyz; vec2 M = abs(A.xy - 0.5); float Near = max(M.x, M.y);
    if (Near < 0.485) A.x *= 0.5; else { Q = P + N * (0.35 + 0.9 * (1.0 - Nl)); A = (Shade1 * vec4(Q, 1.0)).xyz; M = abs(A.xy - 0.5); Near = max(M.x, M.y); if (Near > 0.49 || A.z > 1.0) return 1.0; A.x = A.x * 0.5 + 0.5; }
    vec2 T = vec2(0.5, 1.0) * Extra.y * 0.75; A.z -= 0.0006;
    return 0.25 * (texture(Shadow, vec3(A.xy + vec2(-T.x, -T.y * 0.4), A.z)) + texture(Shadow, vec3(A.xy + vec2(T.x * 0.4, -T.y), A.z)) + texture(Shadow, vec3(A.xy + vec2(T.x, T.y * 0.4), A.z)) + texture(Shadow, vec3(A.xy + vec2(-T.x * 0.4, T.y), A.z)));
}
vec3 Lit(vec3 Base, vec3 N, vec3 P, float Shine, float Glow) { // Солнце с тенью, небо, лампы своей клетки экрана
    vec3 V = Eye.xyz - P; float Far = length(V); V /= Far; float Nl = dot(N, SunWay.xyz), Sh = Nl > 0.0 ? Shaded(P, N, Nl) : 0.0;
    vec3 L = mix(EarthTint.rgb, SkyTint.rgb, N.y * 0.5 + 0.5) + SunTint.rgb * (max(Nl, 0.0) * Sh), Spot = vec3(0.0);
    if (Shine > 0.02) { float Pw = 6.0 + Shine * 90.0; Spot = SunTint.rgb * (pow(max(dot(N, normalize(V + SunWay.xyz)), 0.0), Pw) * Shine * Sh * 0.6); L += Shine * 0.25 * pow(1.0 - max(dot(N, V), 0.0), 4.0) * SkyTint.rgb; }
    if (Extra.z > 0.5) {
        float Dp = max(dot(P - Eye.xyz, Front.xyz), 1.0); ivec3 C = ivec3(gl_FragCoord.xy * Screen.zw, int(clamp(log2(Dp) * 1.5, 0.0, 15.0))); uvec2 Bits = texelFetch(Lamps, ivec2(clamp(C.x, 0, 15), clamp(C.y, 0, 8) + C.z * 9), 0).xy;
        for (int W = 0; W < 2; ++W) for (uint B = W == 0 ? Bits.x : Bits.y; B != 0u; B &= B - 1u) { // Перебираем только те лампы, которые достают до клетки
            uint Low = B & (~B + 1u); int I = W * 32 + int(log2(float(Low)) + 0.5); vec3 D = LampAt[I].xyz - P; float R = dot(D, D) * LampAt[I].w; if (R > 1.0) continue;
            D = normalize(D); float K = (1.0 - R) * (1.0 - R); if (LampWay[I].w > -1.0) K *= smoothstep(LampWay[I].w, LampWay[I].w + 0.12, dot(-D, LampWay[I].xyz)); L += LampTint[I].rgb * (max(dot(N, D), 0.0) * K); if (Shine > 0.02) Spot += LampTint[I].rgb * (pow(max(dot(N, normalize(V + D)), 0.0), 6.0 + Shine * 90.0) * Shine * K * 0.6);
        }
    }
    return Base * mix(L, vec3(1.6), Glow) + Spot;
}
vec3 Hazy(vec3 C, vec3 P) { vec3 D = P - Eye.xyz; float Far = length(D), F = clamp((Far - FogAt.x) * FogAt.y, 0.0, 1.0); F *= F; return mix(C, mix(FogTint.rgb, SkyTop.rgb, smoothstep(0.0, 0.7, D.y / Far)), F); }
vec4 Done(vec3 C, float A) { return vec4(sqrt(min(C / (1.0 + dot(C, vec3(0.08))), 1.0)), A); }
// Рисунок материала по одной из трёх осей. Возвращает наклон (xy), яркость и блеск
vec4 Pattern(float Layer, vec2 Uv) { return texture(Patterns, vec3(Uv * 0.125, Layer)) * vec4(2.0, 2.0, 2.0, 2.0) - vec4(1.0, 1.0, 1.0, 0.0); }
)";
inline const char* PartVs = R"(
layout(location = 0) in vec3 P; layout(location = 1) in vec3 N; layout(location = 2) in uvec4 A; layout(location = 3) in uvec4 B; layout(location = 4) in vec2 Uv;
uniform vec4 RootAt, RootTurn; out vec3 World; out vec3 Normal; out vec3 Local; out vec3 Own; out vec2 Coord; flat out vec4 Tint; flat out vec4 Spin; flat out int Kind;
void main() {
    vec4 Q = vec4(unpackSnorm2x16(A.w), unpackSnorm2x16(B.x)); vec3 S = vec3(unpackHalf2x16(B.y), unpackHalf2x16(B.z).x), L = P * S, M = normalize(N / S);
    World = RootAt.xyz + Turn(RootTurn, vec3(uintBitsToFloat(A.x), uintBitsToFloat(A.y), uintBitsToFloat(A.z)) + Turn(Q, L)); Normal = Turn(RootTurn, Turn(Q, M)); Local = L, Own = M, Coord = Uv; Spin = Q;
    Kind = int(B.z >> 16u & 255u); Tint = vec4(float(B.w & 255u), float(B.w >> 8u & 255u), float(B.w >> 16u & 255u), float(B.w >> 24u)) / 255.0; Tint.rgb *= Tint.rgb; gl_Position = View * vec4(World, 1.0);
}
)";
inline const char* PartFs = R"(
in vec3 World; in vec3 Normal; in vec3 Local; in vec3 Own; in vec2 Coord; flat in vec4 Tint; flat in vec4 Spin; flat in int Kind; uniform vec4 RootTurn; uniform vec4 SkinTint; uniform sampler2D Skin;
void main() {
    vec4 Look = KindLook[Kind]; vec3 N = normalize(Normal), Base = Tint.rgb; float Shine = Look.z, Alpha = Tint.a;
#ifdef TEXTURED
    vec4 T = texture(Skin, Coord); T.rgb *= T.rgb; Base *= mix(vec3(1.0), T.rgb, SkinTint.a) * SkinTint.rgb; Alpha *= mix(1.0, T.a, SkinTint.a); if (Alpha < 0.02) discard;
    #ifdef CUTOUT
    if (Alpha < 0.5) discard;
    #endif
#endif
    if (Look.y > 0.0) { // Узор лежит на той плоскости, к которой повёрнута грань, и растянут по размеру части, а не по грани
        vec3 G = abs(Own); int Axis = G.y >= G.x && G.y >= G.z ? 1 : G.x >= G.z ? 0 : 2; vec2 Uv = Axis == 1 ? Local.xz : Axis == 0 ? Local.zy : Local.xy; float Fade = Look.y;
        vec4 D = Pattern(Look.x, Uv); vec3 X = Axis == 0 ? vec3(0, 0, 1) : vec3(1, 0, 0), Y = Axis == 1 ? vec3(0, 0, 1) : vec3(0, 1, 0); Base *= 1.0 + D.z * Fade * 2.0; Shine *= D.w; N = normalize(N + Turn(RootTurn, Turn(Spin, X * D.x + Y * D.y)) * (Fade * 1.2));
    }
    Out = Done(Hazy(Lit(Base, N, World, Shine, Look.w), World), Alpha);
}
)";
inline const char* DecalVs = R"(
layout(location = 2) in uvec4 A; layout(location = 3) in uvec4 B; uniform vec4 RootAt, RootTurn; uniform vec2 Tile; out vec3 World; out vec3 Normal; out vec3 Local; out vec3 Own; out vec2 Coord; flat out vec4 Tint; flat out vec4 Spin; flat out int Kind;
void main() { // Прямоугольник на нужной грани части, чуть приподнятый над ней
    vec4 Q = vec4(unpackSnorm2x16(A.w), unpackSnorm2x16(B.x)); vec3 S = vec3(unpackHalf2x16(B.y), unpackHalf2x16(B.z).x); int F = int(B.z >> 24u), Ax = F % 3; float Sg = F < 3 ? 1.0 : -1.0; vec2 C = vec2(gl_VertexID & 1, gl_VertexID >> 1), Hx = C - 0.5;
    vec3 M = Ax == 0 ? vec3(Sg, 0, 0) : Ax == 1 ? vec3(0, Sg, 0) : vec3(0, 0, Sg), U = Ax == 0 ? vec3(0, 0, -Sg) : Ax == 1 ? vec3(1, 0, 0) : vec3(Sg, 0, 0), W = Ax == 1 ? vec3(0, 0, Sg) : vec3(0, -1, 0); float Lift = 0.01 + 0.0004 * distance(Eye.xyz, vec3(uintBitsToFloat(A.x), uintBitsToFloat(A.y), uintBitsToFloat(A.z)));
    vec3 L = (M * 0.5 + U * Hx.x + W * Hx.y) * S + M * Lift; vec2 Size = vec2(dot(abs(U), S), dot(abs(W), S)); Coord = Tile.x > 0.0 ? C * Size / Tile : C; World = RootAt.xyz + Turn(RootTurn, vec3(uintBitsToFloat(A.x), uintBitsToFloat(A.y), uintBitsToFloat(A.z)) + Turn(Q, L)); Normal = Turn(RootTurn, Turn(Q, M)); Local = L; Own = M; Spin = Q; Kind = int(B.z >> 16u & 255u);
    Tint = vec4(float(B.w & 255u), float(B.w >> 8u & 255u), float(B.w >> 16u & 255u), float(B.w >> 24u)) / 255.0; Tint.rgb *= Tint.rgb; gl_Position = View * vec4(World, 1.0);
}
)";
inline const char* PartShadeVs = R"(
layout(location = 0) in vec3 P; layout(location = 2) in uvec4 A; layout(location = 3) in uvec4 B; uniform vec4 RootAt, RootTurn; uniform mat4 Sun;
void main() { vec4 Q = vec4(unpackSnorm2x16(A.w), unpackSnorm2x16(B.x)); vec3 S = vec3(unpackHalf2x16(B.y), unpackHalf2x16(B.z).x); gl_Position = Sun * vec4(RootAt.xyz + Turn(RootTurn, vec3(uintBitsToFloat(A.x), uintBitsToFloat(A.y), uintBitsToFloat(A.z)) + Turn(Q, P * S)), 1.0); gl_Position.z = max(gl_Position.z, -gl_Position.w); }
)";
inline const char* Nothing = "void main() {}\n";
inline const char* LandVs = R"(
layout(location = 0) in uvec3 P; layout(location = 1) in uvec2 Oct; layout(location = 2) in uvec4 M; uniform vec4 Patch; out vec3 World; out vec3 Normal; out vec3 Share; flat out ivec3 Kinds3; out float Deep;
#ifdef SHADE
uniform mat4 Sun;
#endif
void main() {
    World = Patch.xyz + (vec3(P) / 1800.0 - 2.0) * Patch.w; vec2 E = vec2(Oct) / 127.5 - 1.0; vec3 N = vec3(E.x, 1.0 - abs(E.x) - abs(E.y), E.y); if (N.y < 0.0) N.xz = (1.0 - abs(N.zx)) * vec2(N.x < 0.0 ? -1.0 : 1.0, N.z < 0.0 ? -1.0 : 1.0); Normal = normalize(N);
    Kinds3 = ivec3(M.xyz); Share = vec3(M.w == 0u, M.w == 1u, M.w == 2u); Deep = float(M.y) / 4.0;
#ifdef SHADE
    gl_Position = Sun * vec4(World, 1.0); gl_Position.z = max(gl_Position.z, -gl_Position.w);
#else
    #ifdef WET
    float T = Extra.w * Water.w * 0.12; World.y -= 0.35; World.y += Water.z * (sin(World.x * 0.13 + T) * 0.5 + sin(World.z * 0.17 + T * 1.3) * 0.35) * clamp(Deep * 0.5, 0.0, 1.0);
    #endif
    gl_Position = View * vec4(World, 1.0);
#endif
}
)";
inline const char* LandFs = R"(
in vec3 World; in vec3 Normal; in vec3 Share; flat in ivec3 Kinds3; in float Deep;
vec3 Base; vec2 Extra2; vec3 Tilt;
void Add(int K, float W, vec3 G, vec3 N) { // Материал на рельефе: узор по той оси, куда смотрит склон, с мягким переходом
    vec4 Look = KindLook[K]; vec3 S = vec3(0.0); float Gloss = 0.0; vec3 Sum = vec3(0.0); 
    if (G.y > 0.05) { vec4 D = Pattern(Look.x, World.xz); S += vec3(D.x, 0.0, D.y) * G.y; Sum += vec3(D.z, D.w, 1.0) * G.y; }
    if (G.x > 0.05) { vec4 D = Pattern(Look.x, World.zy); S += vec3(0.0, D.y, D.x) * G.x; Sum += vec3(D.z, D.w, 1.0) * G.x; }
    if (G.z > 0.05) { vec4 D = Pattern(Look.x, World.xy); S += vec3(D.x, D.y, 0.0) * G.z; Sum += vec3(D.z, D.w, 1.0) * G.z; }
    Sum.xy /= max(Sum.z, 0.01); Base += KindTint[K].rgb * (1.0 + Sum.x * Look.y * 2.0) * W; Tilt += S * (Look.y * 1.4 * W); Extra2 += vec2(Look.z * Sum.y, Look.w * max(0.0, -Sum.x * 2.0)) * W;
}
void main() {
    vec3 N = normalize(Normal), G = abs(N); G = max(G - 0.35, 0.0); G /= G.x + G.y + G.z; Base = vec3(0.0); Extra2 = vec2(0.0); Tilt = vec3(0.0);
    if (Kinds3.x == Kinds3.y && Kinds3.y == Kinds3.z) Add(Kinds3.x, 1.0, G, N); else { vec3 W = Share * Share * (3.0 - 2.0 * Share); W /= W.x + W.y + W.z; if (W.x > 0.02) Add(Kinds3.x, W.x, G, N); if (W.y > 0.02) Add(Kinds3.y, W.y, G, N); if (W.z > 0.02) Add(Kinds3.z, W.z, G, N); }
    float Big = texture(Patterns, vec3(World.xz * 0.004 + World.y * 0.002, 1.0)).b * 2.0 - 1.0; Base *= 1.0 + Big * 0.35; // Крупные пятна прячут повтор узора
    float Near = clamp(1.0 - length(World - Eye.xyz) * 0.002, 0.0, 1.0); Out = Done(Hazy(Lit(Base, normalize(N + Tilt * Near), World, Extra2.x, Extra2.y), World), 1.0);
}
)";
inline const char* WetFs = R"(
in vec3 World; in vec3 Normal; in vec3 Share; flat in ivec3 Kinds3; in float Deep;
void main() { // Вода: рябь из двух бегущих узоров, отражение неба под острым углом, глубина темнее
    float T = Extra.w * Water.w * 0.012; vec2 A = texture(Patterns, vec3(World.xz * 0.045 + vec2(T, T * 0.7), 1.0)).xy, B = texture(Patterns, vec3(World.zx * 0.031 - vec2(T * 0.8, T * 0.5), 1.0)).xy; vec3 N = normalize(Normal), V = normalize(Eye.xyz - World); vec2 R = (A + B - 1.0) * (0.35 + Water.z);
    if (N.y > 0.3) N = normalize(vec3(N.x + R.x, 1.0, N.z + R.y)); if (dot(N, V) < 0.0) N = -N; float F = 0.03 + 0.97 * pow(1.0 - max(dot(N, V), 0.0), 5.0); vec3 Ref = reflect(-V, N), Sky = mix(FogTint.rgb, SkyTop.rgb, smoothstep(0.0, 0.7, Ref.y)); float Sh = Shaded(World, vec3(0, 1, 0), SunWay.y);
    vec3 Tint = KindTint[1].rgb; Tint *= mix(1.6, 0.55, clamp(Deep / 24.0, 0.0, 1.0)); vec3 C = Tint * (SkyTint.rgb + SunTint.rgb * SunWay.y * Sh * 0.7); C = mix(C, Sky, F) + SunTint.rgb * (pow(max(dot(Ref, SunWay.xyz), 0.0), 220.0) * 2.0 * Sh);
    Out = Done(Hazy(C, World), clamp(max(1.0 - exp(-Deep * mix(0.5, 0.05, KindTint[1].a)), F), 0.12, 0.97));
}
)";
inline const char* SkyVs = "out vec2 At; void main() { At = vec2(gl_VertexID & 1, gl_VertexID >> 1) * 4.0 - 1.0; gl_Position = vec4(At, 1.0, 1.0); }\n";
inline const char* SkyFs = R"(
in vec2 At; out vec4 Out; uniform vec4 Right, Up;
void main() { vec3 D = normalize(Front.xyz + Right.xyz * At.x + Up.xyz * At.y); float S = max(dot(D, SunWay.xyz), 0.0); vec3 C = mix(FogTint.rgb, SkyTop.rgb, smoothstep(0.0, 0.7, D.y)); C += SunTint.rgb * (pow(S, 1500.0) * 5.0 + pow(S, 24.0) * 0.10 + pow(S, 4.0) * 0.04); Out = vec4(sqrt(min(C / (1.0 + dot(C, vec3(0.08))), 1.0)), 1.0); }
)";
inline const char* GuiVs = R"(
layout(location = 0) in vec4 Box; layout(location = 1) in vec4 Uv; layout(location = 2) in vec4 Tint; layout(location = 3) in vec4 Look; layout(location = 4) in vec4 Clip; layout(location = 5) in vec2 Mid; uniform vec4 Area, Shift; out vec2 At; out vec2 Coord; flat out vec4 Paint; flat out vec4 Half; flat out vec4 Limits; out vec2 Place;
void main() { vec2 C = vec2(gl_VertexID & 1, gl_VertexID >> 1), P = Box.xy + C * Box.zw; At = (C - 0.5) * Box.zw; Coord = mix(Uv.xy, Uv.zw, C); Paint = Tint; Half = vec4(Box.zw * 0.5, Look.x, Look.y); Limits = vec4(Clip.xy, Clip.xy + Clip.zw); Place = P; if (Look.z != 0.0) { vec2 D = P - Mid; float S = sin(Look.z), K = cos(Look.z); P = Mid + vec2(D.x * K - D.y * S, D.x * S + D.y * K); } gl_Position = vec4((P * Area.xy + Shift.xy) * vec2(2.0, -2.0) + vec2(-1.0, 1.0), Shift.z, 1.0) * Shift.w; }
)";
inline const char* GuiFs = R"(
in vec2 At; in vec2 Coord; flat in vec4 Paint; flat in vec4 Half; flat in vec4 Limits; in vec2 Place; uniform sampler2D Skin; uniform vec4 Mode; out vec4 Out;
void main() { if (Place.x < Limits.x || Place.y < Limits.y || Place.x > Limits.z || Place.y > Limits.w) discard; vec4 T = texture(Skin, Coord), C = Paint; if (Mode.x > 0.5) C *= T; else C.a *= T.r;
    if (Half.z > 0.0 || Half.w > 0.0) { vec2 D = abs(At) - Half.xy + Half.z; float R = min(max(D.x, D.y), 0.0) + length(max(D, 0.0)) - Half.z; C.a *= clamp(0.5 - R * Mode.y, 0.0, 1.0); if (Half.w > 0.0) C.a *= clamp((R + Half.w) * Mode.y + 0.5, 0.0, 1.0); } if (C.a < 0.004) discard; Out = C; }
)";
inline const char* CopyFs = R"(
in vec2 At; out vec4 Out; uniform sampler2D Skin; uniform vec4 Mode;
void main() { // Увеличение с подчёркиванием границ: резкость добавляется там, где сосед не слишком отличается
    vec2 Uv = At * 0.5 + 0.5; vec3 C = texture(Skin, Uv).rgb; if (Mode.z > 0.0) { vec3 A = texture(Skin, Uv + vec2(Mode.x, 0)).rgb, B = texture(Skin, Uv - vec2(Mode.x, 0)).rgb, D = texture(Skin, Uv + vec2(0, Mode.y)).rgb, E = texture(Skin, Uv - vec2(0, Mode.y)).rgb, Low = min(C, min(min(A, B), min(D, E))), High = max(C, max(max(A, B), max(D, E))); C = clamp(C + (C * 4.0 - A - B - D - E) * Mode.z, Low, High); } Out = vec4(C, 1.0); }
)";

} // namespace Frozen::Shaders
