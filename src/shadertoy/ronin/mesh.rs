//! Front-facing relief mesh. Profiles are (row, left edge, right edge)
//! in the original portrait. Back-to-front layers keep strands translucent.
#[repr(C)]
#[derive(bytemuck::Pod, bytemuck::Zeroable, Copy, Clone)]
pub(super) struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv_part: [f32; 4],
}
#[derive(Default)]
pub(super) struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}
fn depth(layer: u8, x: f32, y: f32, u: f32) -> f32 {
    let g = |cx: f32, cy: f32, sx: f32, sy: f32| {
        (-((x - cx) / sx).powi(2) - ((y - cy) / sy).powi(2)).exp()
    };
    let dome = (1. - (u * 2. - 1.).powi(2)).max(0.).sqrt();
    match layer {
        0 => -110. + 31. * dome,
        1 => -79. + 21. * dome,
        2 => {
            -90. + 120. * dome
                + 88. * g(830., 894., 306., 211.)
                + 57. * g(492., 751., 128., 165.)
                + 47. * g(1180., 736., 135., 184.)
                + 36. * g(843., 550., 180., 158.)
                + 25. * g(1015., 717., 75., 92.)
        }
        _ => {
            let mut z = 31.
                + 90. * g(839., 297., 183., 251.)
                + 57. * g(843., 429., 104., 97.)
                + 22. * g(840., 369., 32., 63.);
            for dx in [-1., 1.] {
                z += 24. * g(840. + dx * 84., 388., 52., 48.)
                    - 14. * g(840. + dx * 64., 352., 34., 22.)
                    + 41. * g(840. + dx * 103., 465., 37., 48.);
            }
            z + 42. * g(889., 154., 175., 144.)
        }
    }
}
impl Mesh {
    /// Torso relief for the transparent portraits. Store the rest projection
    /// alongside depth so the skull is rigid while the rib cage expands.
    pub fn bust(design: usize) -> Self {
        let mut mesh = Self::default();
        let (cols, rows) = (144u32, 96u32);
        let shoulder = [520., 462., 438., 432., 427., 422.][design];
        let depth = |x: f32, y: f32| {
            let lobe = |cx: f32, cy: f32, rx: f32, ry: f32| {
                (-((x-cx)/rx).powi(2) - ((y-cy)/ry).powi(2)).exp()
            };
            102.*lobe(769., shoulder+240., 393., 364.)
                + 72.*lobe(798., 231., 182., 210.)
                + 42.*lobe(440., shoulder+90., 177., 100.)
                + 42.*lobe(1096., shoulder+90., 177., 100.)
        };
        for row in 0..=rows {
            for col in 0..=cols {
                let x = 1536.*col as f32 / cols as f32;
                let y = 1024.*row as f32 / rows as f32;
                let z = depth(x,y);
                let d = 1.-z/1550.;
                let i = mesh.vertices.len() as u32;
                mesh.vertices.push(Vertex {
                    position: [(x-768.)*d, (512.-y)*d, z],
                    normal: [depth(x-1.,y)-depth(x+1.,y),depth(x,y+1.)-depth(x,y-1.),2.],
                    // Negative marks the single-piece bust. Ronin uses positive
                    // layer IDs, including 4 for the hair around the head.
                    uv_part: [x,y,shoulder,-1.],
                });
                if row > 0 && col > 0 {
                    mesh.indices.extend([i-cols-2,i-1,i,i-cols-2,i,i-cols-1]);
                }
            }
        }
        mesh
    }

    fn surface(&mut self, layer: u8, cols: u32, rows: &[(u16, u16, u16)]) {
        let start = self.vertices.len() as u32;
        for (i, pair) in rows.windows(2).enumerate() {
            let [(a, l, r), (b, l1, r1)] = [pair[0], pair[1]];
            let steps = (b - a).div_ceil(5);
            for j in u16::from(i > 0)..=steps {
                let f = j as f32 / steps as f32;
                let lerp = |a: u16, b: u16| a as f32 * (1. - f) + b as f32 * f;
                let y = lerp(a, b);
                let left = lerp(l, l1);
                let width = lerp(r, r1) - left;
                let base = self.vertices.len() as u32;
                for k in 0..cols {
                    let u = k as f32 / (cols - 1) as f32;
                    let x = left + width * u;
                    let z = depth(layer, x, y, u);
                    let d = 1. - z / 1550.;
                    let dx = depth(layer, x + 1., y, u + 1. / width)
                        - depth(layer, x - 1., y, u - 1. / width);
                    let dy = depth(layer, x, y + 1., u) - depth(layer, x, y - 1., u);
                    self.vertices.push(Vertex {
                        position: [(x - 836.) * d, (470.5 - y) * d, z],
                        normal: [-dx, dy, 2.],
                        uv_part: [x, y, u, layer.max(1) as f32],
                    });
                    if base > start && k + 1 < cols {
                        let p = base + k - cols;
                        let q = base + k;
                        self.indices.extend([p, q, p + 1, q, q + 1, p + 1]);
                    }
                }
            }
        }
    }
    pub fn new() -> Self {
        let mut m = Self::default();
        m.surface(
            0,
            16,
            &[
                (260, 1164, 1171),
                (265, 1153, 1185),
                (274, 1148, 1203),
                (284, 1144, 1214),
                (296, 1140, 1211),
                (318, 1135, 1201),
                (465, 1072, 1145),
                (510, 1052, 1127),
                (545, 1031, 1111),
                (604, 1012, 1092),
            ],
        );
        m.surface(
            1,
            32,
            &[
                (509, 1024, 1042),
                (516, 1014, 1074),
                (529, 1005, 1100),
                (550, 1006, 1132),
                (562, 1014, 1140),
                (575, 1024, 1134),
                (581, 1054, 1114),
            ],
        );
        m.surface(
            2,
            117,
            &[
                (437, 834, 857),
                (448, 752, 965),
                (463, 699, 1006),
                (476, 649, 1030),
                (492, 599, 1026),
                (501, 579, 1024),
                (517, 584, 1019),
                (541, 594, 1016),
                (579, 614, 1027),
                (598, 615, 1117),
                (610, 601, 1127),
                (626, 559, 1138),
                (651, 491, 1209),
                (679, 452, 1223),
                (703, 438, 1245),
                (732, 413, 1263),
                (777, 393, 1286),
                (792, 398, 1287),
                (804, 414, 1285),
                (823, 407, 1281),
                (841, 395, 1263),
                (883, 376, 1270),
                (919, 357, 1305),
                (946, 344, 1319),
                (988, 319, 1350),
            ],
        );
        m.surface(
            2,
            28,
            &[
                (596, 558, 568),
                (602, 539, 580),
                (620, 486, 599),
                (632, 468, 594),
                (642, 464, 573),
                (653, 473, 526),
                (659, 484, 501),
            ],
        );
        m.surface(
            2,
            24,
            &[
                (617, 1145, 1151),
                (628, 1106, 1183),
                (650, 1104, 1221),
                (665, 1114, 1226),
                (682, 1188, 1222),
            ],
        );
        m.surface(
            3,
            83,
            &[
                (20, 814, 832),
                (25, 786, 861),
                (44, 737, 925),
                (53, 716, 944),
                (81, 699, 962),
                (103, 672, 1003),
                (131, 660, 1011),
                (156, 645, 1028),
                (178, 636, 1045),
                (201, 635, 1084),
                (212, 641, 1071),
                (226, 649, 1066),
                (246, 653, 1063),
                (267, 669, 1057),
                (286, 679, 1051),
                (300, 678, 1043),
                (310, 666, 1040),
                (343, 671, 1036),
                (370, 681, 1024),
                (398, 694, 1016),
                (412, 703, 1008),
                (428, 724, 1001),
                (443, 705, 978),
                (464, 705, 974),
                (486, 714, 968),
                (505, 727, 956),
                (514, 752, 922),
                (537, 820, 870),
            ],
        );
        // Leave room beyond the opaque head for the flyaways. Their
        // individual tips are resolved from the portrait in the shader.
        m.surface(
            4,
            32,
            &[
                (17, 898, 996),
                (62, 897, 1022),
                (116, 951, 1057),
                (161, 984, 1104),
                (233, 1000, 1128),
                (308, 1012, 1107),
                (348, 1003, 1086),
                (401, 979, 1075),
                (442, 979, 1057),
                (462, 971, 1047),
            ],
        );
        m.surface(
            4,
            24,
            &[
                (30, 707, 777),
                (88, 646, 747),
                (165, 592, 690),
                (228, 580, 678),
                (275, 588, 662),
                (320, 593, 649),
                (372, 599, 626),
            ],
        );
        m.surface(
            4,
            9,
            &[
                (384, 963, 1009),
                (467, 970, 998),
                (512, 964, 977),
                (538, 958, 959),
            ],
        );
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ronin_flyaways_never_use_the_bust_projection() {
        let ronin = Mesh::new();
        assert!(ronin.vertices.iter().any(|v| v.uv_part[3] == 4.));
        assert!(ronin.vertices.iter().all(|v| v.uv_part[3] > 0.));
        assert!(Mesh::bust(0).vertices.iter().all(|v| v.uv_part[3] < 0.));
    }
}
