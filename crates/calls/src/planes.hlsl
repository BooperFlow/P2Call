// Уменьшает картинку экрана и раскладывает её на плоскости I420: по одной за проход.

Texture2D screen : register(t0);
SamplerState nearby : register(s0);

cbuffer Plan : register(b0) {
    float4 weights;  // вклад красного, зелёного, синего и постоянная добавка
    float2 used;     // какую часть текстуры занимает картинка
    float2 spread;   // на сколько отступить, чтобы при уменьшении не терять точки
};

struct Corner {
    float4 place : SV_Position;
    float2 at : TEXCOORD0;
};

Corner cover(uint id : SV_VertexID) {
    float2 corner = float2((id << 1) & 2, id & 2);
    Corner result;
    result.place = float4(corner * float2(2, -2) + float2(-1, 1), 0, 1);
    result.at = corner * used;
    return result;
}

float plane(Corner corner) : SV_Target {
    float3 sum = 0;
    [unroll] for (int i = 0; i < 4; i++) {
        float2 side = float2(i & 1, i >> 1) * 2 - 1;
        sum += screen.SampleLevel(nearby, corner.at + side * spread, 0).rgb;
    }
    return dot(weights, float4(sum / 4, 1));
}
