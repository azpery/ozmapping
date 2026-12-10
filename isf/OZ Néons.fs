/*{
    "DESCRIPTION": "Tubes de néon qui ondulent et pulsent sur les temps",
    "CREDIT": "OZ Mapping",
    "ISFVSN": "2",
    "CATEGORIES": ["Generator"],
    "INPUTS": [
        {"NAME": "lignes", "LABEL": "Nombre de tubes", "TYPE": "float", "DEFAULT": 6.0, "MIN": 1.0, "MAX": 16.0},
        {"NAME": "ondulation", "LABEL": "Ondulation", "TYPE": "float", "DEFAULT": 0.35, "MIN": 0.0, "MAX": 1.0},
        {"NAME": "epaisseur", "LABEL": "Épaisseur", "TYPE": "float", "DEFAULT": 0.3, "MIN": 0.05, "MAX": 1.0},
        {"NAME": "couleur", "LABEL": "Couleur", "TYPE": "color", "DEFAULT": [1.0, 0.2, 0.7, 1.0]},
        {"NAME": "arcenciel", "LABEL": "Arc-en-ciel", "TYPE": "bool", "DEFAULT": true},
        {"NAME": "sens", "LABEL": "Sens", "TYPE": "long", "VALUES": [0, 1, 2], "LABELS": ["Horizontal", "Vertical", "Cercles"], "DEFAULT": 0},
        {"NAME": "temps", "LABEL": "Flash sur les temps", "TYPE": "event"}
    ]
}*/

vec3 teinte(float t) {
    return 0.5 + 0.5 * cos(6.28318 * (t + vec3(0.0, 0.33, 0.67)));
}

void main() {
    vec2 uv = isf_FragNormCoord;
    float aspect = RENDERSIZE.x / RENDERSIZE.y;
    vec2 p = (uv - 0.5) * vec2(aspect, 1.0);
    float axe = sens == 0 ? p.y : sens == 1 ? p.x : length(p);
    float le_long = sens == 0 ? p.x : sens == 1 ? p.y : atan(p.y, p.x) / 3.14159;
    vec3 col = vec3(0.0);
    float n = floor(lignes);
    for (float k = 0.0; k < 16.0; k++) {
        if (k >= n) break;
        float f = (k + 0.5) / n;
        float centre = sens == 2 ? f * 0.75 : f - 0.5;
        float onde = sin(le_long * (3.0 + k) + TIME * (0.7 + 0.23 * k) + k * 1.7) * ondulation * 0.5 / n;
        float d = abs(axe - centre - onde);
        float w = epaisseur * 0.012;
        // Cœur net (lissé sur un pixel) et halo doux autour.
        float coeur = 1.0 - smoothstep(w, w + 1.5 / RENDERSIZE.y, d);
        float halo = w / (d + w) * 0.6;
        vec3 c = arcenciel ? teinte(f + TIME * 0.05) : couleur.rgb;
        col += c * halo + mix(c, vec3(1.0), 0.7) * coeur;
    }
    if (temps) col *= 1.8;
    gl_FragColor = vec4(col, 1.0);
}
