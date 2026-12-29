#pragma once
#include "Maths.hpp"
#include <string_view>

namespace Frozen {

// Материалы частей и рельефа. Номера уходят в сеть и в файлы, поэтому новые добавляются только в конец
enum class Material : uint8_t {
    Air, Water, Grass, LeafyGrass, Ground, Mud, Sand, Sandstone, Rock, Slate, Limestone, Basalt, CrackedLava, Snow, Ice, Glacier, Salt, Pavement, Asphalt, Concrete, Cobblestone, Brick, WoodPlanks,
    Plastic, SmoothPlastic, Wood, Metal, DiamondPlate, Foil, Marble, Granite, Fabric, Glass, Neon, ForceField, Count
};
struct MaterialInfo {
    std::string_view Name; Vec3 Color; // Цвет материала на рельефе
    float Friction, Bounce, Density;   // Плотность относительно воды
    uint8_t Pattern; float Rough, Shine, Glow; // Рисунок текстуры, её контраст, сила блика и собственное свечение
};
enum Pattern : uint8_t { Smooth, Speckle, Blades, Grain, Cracks, Layers, Bricks, Stones, Planks, Weave, Brushed, Plates, Veins, Tiles };
inline constexpr MaterialInfo Materials[(int)Material::Count] = {
    {"Air", {0, 0, 0}, 0, 0, 0, Smooth, 0, 0, 0},
    {"Water", {.05f, .33f, .47f}, 0, 0, 1, Smooth, 0, .9f, 0},
    {"Grass", {.32f, .50f, .21f}, .4f, .1f, .9f, Blades, .5f, .05f, 0},
    {"LeafyGrass", {.38f, .55f, .24f}, .4f, .2f, .9f, Blades, .8f, .05f, 0},
    {"Ground", {.40f, .31f, .22f}, .5f, .1f, .9f, Speckle, .55f, .02f, 0},
    {"Mud", {.27f, .20f, .14f}, .3f, .1f, .9f, Speckle, .35f, .25f, 0},
    {"Sand", {.76f, .68f, .48f}, .5f, .05f, 1.6f, Speckle, .22f, .05f, 0},
    {"Sandstone", {.66f, .50f, .32f}, .5f, .15f, 2.7f, Layers, .35f, .05f, 0},
    {"Rock", {.42f, .42f, .43f}, .5f, .17f, 2.7f, Cracks, .5f, .08f, 0},
    {"Slate", {.36f, .39f, .41f}, .4f, .2f, 2.7f, Layers, .4f, .15f, 0},
    {"Limestone", {.72f, .69f, .60f}, .5f, .15f, 2.7f, Stones, .25f, .06f, 0},
    {"Basalt", {.17f, .17f, .19f}, .7f, .15f, 2.7f, Cracks, .45f, .12f, 0},
    {"CrackedLava", {.22f, .10f, .07f}, .65f, .15f, 2.7f, Cracks, .9f, .05f, .8f},
    {"Snow", {.90f, .92f, .95f}, .3f, .03f, .9f, Speckle, .08f, .2f, 0},
    {"Ice", {.62f, .78f, .88f}, .02f, .15f, .92f, Veins, .2f, .8f, 0},
    {"Glacier", {.52f, .72f, .83f}, .05f, .15f, .92f, Cracks, .2f, .6f, 0},
    {"Salt", {.88f, .86f, .83f}, .5f, .05f, 2.2f, Cracks, .12f, .15f, 0},
    {"Pavement", {.55f, .55f, .54f}, .5f, .17f, 2.7f, Tiles, .25f, .08f, 0},
    {"Asphalt", {.24f, .24f, .25f}, .8f, .2f, 2.4f, Speckle, .35f, .05f, 0},
    {"Concrete", {.58f, .58f, .56f}, .7f, .2f, 2.4f, Speckle, .15f, .05f, 0},
    {"Cobblestone", {.47f, .46f, .44f}, .5f, .17f, 2.7f, Stones, .55f, .1f, 0},
    {"Brick", {.55f, .30f, .24f}, .8f, .15f, 1.9f, Bricks, .4f, .05f, 0},
    {"WoodPlanks", {.55f, .39f, .25f}, .48f, .2f, .35f, Planks, .4f, .1f, 0},
    {"Plastic", {.64f, .64f, .65f}, .3f, .5f, .7f, Speckle, .04f, .35f, 0},
    {"SmoothPlastic", {.64f, .64f, .65f}, .2f, .5f, .7f, Smooth, 0, .5f, 0},
    {"Wood", {.52f, .36f, .22f}, .48f, .2f, .35f, Grain, .35f, .1f, 0},
    {"Metal", {.60f, .61f, .63f}, .4f, .25f, 7.8f, Brushed, .12f, .9f, 0},
    {"DiamondPlate", {.60f, .61f, .63f}, .35f, .25f, 7.8f, Plates, .3f, .9f, 0},
    {"Foil", {.75f, .75f, .77f}, .4f, .25f, 2.7f, Veins, .25f, 1, 0},
    {"Marble", {.83f, .82f, .80f}, .2f, .17f, 2.6f, Veins, .3f, .6f, 0},
    {"Granite", {.50f, .47f, .46f}, .4f, .2f, 2.7f, Speckle, .5f, .3f, 0},
    {"Fabric", {.55f, .50f, .48f}, .35f, .05f, .7f, Weave, .3f, .02f, 0},
    {"Glass", {.80f, .88f, .92f}, .25f, .2f, 2.4f, Smooth, 0, 1, 0},
    {"Neon", {1, 1, 1}, .3f, .2f, .7f, Smooth, 0, 0, 1},
    {"ForceField", {.6f, .8f, 1}, .25f, .2f, 2.4f, Smooth, 0, .5f, .5f},
};
inline const MaterialInfo& Info(Material M) { return Materials[(int)M < (int)Material::Count ? (int)M : 0]; }
inline Material FindMaterial(std::string_view Name, Material Else = Material::Plastic) { for (int I = 0; I < (int)Material::Count; ++I) if (Materials[I].Name == Name) return Material(I); return Else; }

} // namespace Frozen
