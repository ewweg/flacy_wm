#version 100
//_DEFINES_
#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif
precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
varying vec2 v_coords;
uniform float alpha;
uniform vec2 u_size;
uniform float u_radius;
uniform float u_time;
uniform float u_event;
uniform float u_progress;
uniform float u_zoom;
// The framebuffer copy is clipped to the output. These uniforms map the
// clipped quad back to the full window and into the captured texture.
uniform vec2 u_capture_size;
uniform vec2 u_capture_offset;
uniform vec3 u_capture_uv_x;
uniform vec3 u_capture_uv_y;
vec3 backdrop(vec2 uv) {
    vec2 clipped = (uv * u_size - u_capture_offset) / u_capture_size;
    vec3 point = vec3(clamp(clipped, 0.0, 1.0), 1.0);
    return texture2D(tex, vec2(dot(u_capture_uv_x, point), dot(u_capture_uv_y, point))).rgb;
}
void main() {
    vec2 window_uv = (v_coords * u_capture_size + u_capture_offset) / u_size;
    vec2 p = window_uv * 2.0 - 1.0;
    float edge = pow(max(abs(p.x), abs(p.y)), 8.0);
    vec2 uv = clamp(window_uv - p * edge * 0.018, 0.0, 1.0);
    vec2 step = vec2(3.0) / max(u_size, vec2(1.0));
    vec3 c = backdrop(uv) * 0.2;
    c += backdrop(uv + vec2(step.x, 0.0)) * 0.12;
    c += backdrop(uv - vec2(step.x, 0.0)) * 0.12;
    c += backdrop(uv + vec2(0.0, step.y)) * 0.12;
    c += backdrop(uv - vec2(0.0, step.y)) * 0.12;
    c += backdrop(uv + step) * 0.08;
    c += backdrop(uv - step) * 0.08;
    c += backdrop(uv + vec2(step.x, -step.y)) * 0.08;
    c += backdrop(uv + vec2(-step.x, step.y)) * 0.08;
    c = mix(c, vec3(0.72, 0.83, 0.98), 0.12) + edge * 0.13;
    float radius = min(u_radius, min(u_size.x, u_size.y) * 0.5);
    vec2 q = abs(window_uv * u_size - u_size * 0.5) - u_size * 0.5 + radius;
    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
    float mask = 1.0 - smoothstep(-1.0, 0.5, d);
    gl_FragColor = vec4(c, 1.0) * mask * alpha;
}
