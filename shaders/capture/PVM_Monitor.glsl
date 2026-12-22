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
    vec3 color = texture(Texture, vTex).rgb;

    // One complete RGB triad per three screen pixels.
    float x = floor(vTex.x * outputWidth);
    vec3 mask = vec3(0.96) + 0.048 * cos((vec3(x) - vec3(0.0, 1.0, 2.0)) * 2.0943951);
    color *= mask;

    color = ApplyDisplayScanlines(color, vTex.y * outputHeight, 0.18);

    vec2 dist = vTex - 0.5;
    color *= clamp(1.0 - dot(dist, dist) * 0.38, 0.0, 1.0);

    float luma = dot(color, vec3(0.299, 0.587, 0.114));
    color = mix(vec3(luma, luma, luma), color, saturation);
    color *= brightness;
    color *= tint.rgb;

    fragColor = vec4(clamp(color, 0.0, 1.0), tint.a);
}

#endif
