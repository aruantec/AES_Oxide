#ifdef VERTEX

layout(location = 0) in vec2 VertexCoord;
layout(location = 1) in vec2 TexCoord;
out vec2 vTex;

void main()
{
    vTex = TexCoord;
    gl_Position = vec4(VertexCoord, 0.0, 1.0);
}

#endif

#ifdef FRAGMENT

uniform sampler2D Texture;
uniform float FrameCount;
uniform float FrameDirection;
uniform vec2 TextureSize;
uniform vec2 InputSize;
uniform vec2 OutputSize;
uniform float uBrightness;
uniform float uSaturation;
uniform vec4 uColorTint;

in vec2 vTex;
out vec4 fragColor;

#define timeSeconds (FrameCount / 60.0)
#define brightness uBrightness
#define saturation uSaturation
#define tint uColorTint
#define sourceWidth TextureSize.x
#define sourceHeight TextureSize.y
#define outputWidth OutputSize.x
#define outputHeight OutputSize.y
#define sourceIsSrgb 1.0

vec3 ApplyDisplayScanlines(vec3 color, float pixelY, float strength)
{
    // Anchor the beam to the visible display. At half-pixel centres
    // sin(pi*y) squared would dim every row by the same amount.
    float pitch = max(2.0, floor(outputHeight / 240.0 + 0.5));
    float scan = 0.5 - 0.5 * cos((pixelY - 0.5) * 6.2831853 / pitch);
    return color * (1.0 - scan * strength);
}

void main()
{
    // One beam per line, RGB in registration even at 8x internal scale.
    vec3 color = texture(Texture, vTex).rgb;
    float luma = dot(color, vec3(0.299, 0.587, 0.114));
    float strength = mix(0.34, 0.20, smoothstep(0.08, 0.90, luma));
    color = ApplyDisplayScanlines(color, vTex.y * outputHeight, strength);
    color *= 1.10 - 0.16 * dot(vTex - 0.5, vTex - 0.5);
    float beam = dot(color, vec3(0.299, 0.587, 0.114));
    color = mix(vec3(beam), color, saturation);
    fragColor = vec4(clamp(color * brightness * tint.rgb, 0.0, 1.0), tint.a);
}

#endif
