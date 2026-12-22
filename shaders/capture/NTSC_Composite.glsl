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
    vec2 uv = vTex;
    vec2 texel = 1.0 / vec2(max(sourceWidth, 1.0), max(sourceHeight, 1.0));

    // Composite video has lower horizontal chroma bandwidth.
    // Soften the colour difference while keeping monochrome edges aligned.
    vec3 weights = vec3(0.299, 0.587, 0.114);
    vec3 c0 = texture(Texture, uv).rgb;
    vec2 dx = vec2(min(texel.x, 3.0 / max(outputWidth, 1.0)), 0.0);
    vec3 pair = texture(Texture, uv - dx).rgb + texture(Texture, uv + dx).rgb;
    vec3 wide = texture(Texture, uv - 2.0 * dx).rgb + texture(Texture, uv + 2.0 * dx).rgb;
    vec3 chroma = (wide + 2.0 * pair + 3.0 * c0) / 9.0;
    float y = dot(mix(c0, pair * 0.5, 0.16), weights);
    vec3 color = chroma + vec3(y - dot(chroma, weights));

    color = ApplyDisplayScanlines(color, vTex.y * outputHeight, 0.16);

    vec2 dist = uv - 0.5;
    color *= clamp(1.0 - dot(dist, dist) * 0.3, 0.0, 1.0);

    float luma = dot(color, vec3(0.299, 0.587, 0.114));
    color = mix(vec3(luma, luma, luma), color, saturation * 0.95);
    color = pow(clamp(color, 0.0, 1.0), vec3(0.98));
    color *= brightness;
    color *= tint.rgb;

    fragColor = vec4(color, tint.a);
}

#endif
