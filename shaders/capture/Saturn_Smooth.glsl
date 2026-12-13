// Saturn sprites can cover several output pixels at higher scales.
// Follow their contours while keeping the centre of a thin stroke.
in vec2 vTex;
out vec4 fragColor;

float luma(vec3 c) {
    return dot(c, vec3(0.299, 0.587, 0.114));
}

void main() {
    float base = mod(TextureSize.x, 352.0) < 0.5 ? 352.0 : 320.0;
    float scale = max(1.0, floor(TextureSize.x / base + 0.5));
    vec2 px = vec2(scale) / TextureSize;
    vec3 c = texture(Texture, vTex).rgb;
    vec3 n = texture(Texture, vTex - vec2(0.0, px.y)).rgb;
    vec3 s = texture(Texture, vTex + vec2(0.0, px.y)).rgb;
    vec3 w = texture(Texture, vTex - vec2(px.x, 0.0)).rgb;
    vec3 e = texture(Texture, vTex + vec2(px.x, 0.0)).rgb;
    vec2 grad = vec2(luma(e - w), luma(s - n));
    float strength = length(grad);
    vec2 tangent = vec2(-grad.y, grad.x) / max(strength, 0.001);
    vec3 a = texture(Texture, vTex + tangent * px * 0.65).rgb;
    vec3 b = texture(Texture, vTex - tangent * px * 0.65).rgb;
    vec3 pair = (a + b) * 0.5;
    float keep = 1.0 - smoothstep(0.24, 0.62, abs(luma(pair - c)));
    float edge = smoothstep(0.035, 0.28, strength);
    vec3 contour = mix(c, pair, 0.62 * keep);
    vec3 local = texture(Texture, vTex + px * 0.23).rgb
               + texture(Texture, vTex - px * 0.23).rgb
               + texture(Texture, vTex + px * vec2(-0.23, 0.23)).rgb
               + texture(Texture, vTex + px * vec2(0.23, -0.23)).rgb;
    fragColor = vec4(mix(c, mix(contour, local * 0.25, 0.35), edge), 1.0);
}
