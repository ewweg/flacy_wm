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
uniform mat3 tex_matrix;
uniform float alpha;
uniform vec2 u_size;
uniform float u_radius;
uniform float u_time;
uniform float u_event;
uniform float u_progress;
uniform float u_zoom;
vec2 surface_position() {
    // Smithay maps destination-local pixels to cropped/transformed texture UVs.
    // Undo that affine map for the mask; sampling must keep the original UVs.
    vec2 uv = v_coords - tex_matrix[2].xy;
    float determinant = tex_matrix[0].x * tex_matrix[1].y
                      - tex_matrix[1].x * tex_matrix[0].y;
    return vec2(tex_matrix[1].y * uv.x - tex_matrix[1].x * uv.y,
                tex_matrix[0].x * uv.y - tex_matrix[0].y * uv.x) / determinant;
}
void main() {
    vec4 color = texture2D(tex, v_coords);
#ifdef NO_ALPHA
    color.a = 1.0;
#endif
    float radius = min(u_radius, min(u_size.x, u_size.y) * 0.5);
    vec2 q = abs(surface_position() - u_size * 0.5) - u_size * 0.5 + radius;
    float distance = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
    float mask = 1.0 - smoothstep(-1.0, 0.5, distance);
    gl_FragColor = color * alpha * mask;
}
