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

// About 5.7 output pixels per beam at 1038p. The trace bends slightly
// near the sides, with tighter spacing towards the top and bottom.
// Integrate the cosine over a pixel to keep small previews stable.
vec3 raster(vec3 color, vec2 q, float height)
{
    float lines = min(182.0, height / 2.65);
    float phase = 0.5 * lines * q.y * (1.0 + 0.021 * q.x*q.x + 0.018 * q.y*q.y);
    float stepY = lines / height * (1.0 + 0.021 * q.x*q.x + 0.054 * q.y*q.y);
    float span = 3.14159265 * stepY;
    float wave = cos(6.2831853 * phase) * sin(span) / max(span, 0.001);

    // Brighter phosphor spots widen and fill more of the dark gap.
    float peak = max(color.r, max(color.g, color.b));
    float bright = smoothstep(0.55, 1.0, peak);
    float amplitude = mix(0.235, 0.145, bright);
    return color * mix(1.0, 0.875, bright) * (1.0 + amplitude * wave);
}

// Signed distance in physical output pixels. Bow each side inwards
// at its ends, keeping equal bevel width on all four sides.
float tubeDistance(vec2 p, vec2 extent, float radius)
{
    vec2 d = abs(p) - extent + radius;
    return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - radius;
}

void main()
{
    vec2 size = max(OutputSize, vec2(1.0));
    float unit = min(size.x, size.y);
    vec2 q = vTex * 2.0 - 1.0;
    vec2 halfGlass = max(size * 0.5 - max(3.5, unit * 0.011), vec2(1.0));
    vec2 bow = unit * 0.016 * q.yx * q.yx;
    vec2 p = (vTex - 0.5) * size;
    float d = tubeDistance(p, halfGlass - bow, unit * 0.072);
    float coverage = 1.0 - smoothstep(-0.9, 0.9, d);

    // Map the original edges to the glass so the bezel does not
    // eat the HUD. Only the rounded corners mask the picture.
    vec2 tube = p / max(halfGlass - bow, vec2(1.0));
    tube *= 1.0 - 0.042 * (1.0 - tube * tube);
    vec2 uv = clamp(0.5 + 0.5 * tube, 0.0, 1.0);
    vec3 color = texture(Texture, uv).rgb;
    // Horizontal spot spread stays in register across all three channels.
    vec2 dx = vec2(1.15 / size.x, 0.0);
    vec3 sides = 0.5 * (texture(Texture, uv - dx).rgb + texture(Texture, uv + dx).rgb);
    color = mix(color, sides, 0.23) + 0.09 * max(sides - color - 0.15, 0.0);
    color = raster(color, q, size.y) * (1.0 - 0.065 * dot(q, q));

    // Smoked glass only attenuates the picture. Keep pure black black
    // and let the transmission increase smoothly into the clear centre.
    float depth = -d / max(unit * 0.027, 1.0);
    color *= mix(0.32, 1.0, smoothstep(0.0, 1.0, depth));
    float luma = dot(color, vec3(0.299, 0.587, 0.114));
    color = mix(vec3(luma), color, saturation);
    fragColor = vec4(clamp(color * coverage * brightness * tint.rgb, 0.0, 1.0), tint.a);
}

#endif
