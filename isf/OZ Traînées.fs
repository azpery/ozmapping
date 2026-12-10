/*{
    "DESCRIPTION": "Billes lumineuses qui laissent des traînées (tampon persistant : l'image précédente s'estompe)",
    "CREDIT": "OZ Mapping",
    "ISFVSN": "2",
    "CATEGORIES": ["Generator"],
    "INPUTS": [
        {"NAME": "billes", "LABEL": "Nombre de billes", "TYPE": "float", "DEFAULT": 5.0, "MIN": 1.0, "MAX": 12.0},
        {"NAME": "persistance", "LABEL": "Longueur des traînées", "TYPE": "float", "DEFAULT": 0.93, "MIN": 0.5, "MAX": 0.995},
        {"NAME": "taille", "LABEL": "Taille", "TYPE": "float", "DEFAULT": 0.03, "MIN": 0.005, "MAX": 0.12},
        {"NAME": "derive", "LABEL": "Dérive des traînées", "TYPE": "float", "DEFAULT": 0.3, "MIN": 0.0, "MAX": 1.0}
    ],
    "PASSES": [
        {"TARGET": "memoire", "PERSISTENT": true},
        {}
    ]
}*/

vec3 teinte(float t) {
    return 0.5 + 0.5 * cos(6.28318 * (t + vec3(0.0, 0.33, 0.67)));
}

void main() {
    vec2 uv = isf_FragNormCoord;
    if (PASSINDEX == 0) {
        float aspect = RENDERSIZE.x / RENDERSIZE.y;
        // L'image précédente, légèrement aspirée vers le centre, qui s'estompe.
        vec2 src = 0.5 + (uv - 0.5) * (1.0 + derive * 0.01);
        vec3 col = IMG_NORM_PIXEL(memoire, src).rgb * persistance;
        vec2 p = (uv - 0.5) * vec2(aspect, 1.0);
        float n = floor(billes);
        for (float k = 0.0; k < 12.0; k++) {
            if (k >= n) break;
            float t = TIME * (0.5 + 0.13 * k) + k * 2.4;
            vec2 c = vec2(sin(t * 1.3 + k) * 0.42 * aspect, cos(t * 0.9 + 1.7 * k) * 0.42);
            float d = length(p - c);
            col += teinte(k / n + TIME * 0.03) * (1.0 - smoothstep(taille * 0.6, taille, d));
        }
        gl_FragColor = vec4(min(col, vec3(1.5)), 1.0);
    } else {
        gl_FragColor = vec4(IMG_NORM_PIXEL(memoire, uv).rgb, 1.0);
    }
}
