/*
 * The Clear BSD License
 * Copyright Semtech Corporation 2022. All rights reserved.
 *
 * Redistribution and use in source and binary forms, with or without
 * modification, are permitted (subject to the limitations in the disclaimer
 * below) provided that the following conditions are met:
 *     * Redistributions of source code must retain the above copyright
 *       notice, this list of conditions and the following disclaimer.
 *     * Redistributions in binary form must reproduce the above copyright
 *       notice, this list of conditions and the following disclaimer in the
 *       documentation and/or other materials provided with the distribution.
 *     * Neither the name of the Semtech corporation nor the
 *       names of its contributors may be used to endorse or promote products
 *       derived from this software without specific prior written permission.
 *
 * NO EXPRESS OR IMPLIED LICENSES TO ANY PARTY'S PATENT RIGHTS ARE GRANTED BY
 * THIS LICENSE. THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND
 * CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT
 * NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A
 * PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL SEMTECH CORPORATION BE
 * LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
 * CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
 * SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
 * INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
 * CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
 * ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
 * POSSIBILITY OF SUCH DAMAGE.
 */

// SWL2001 lbm_examples/radio_hal/lr20xx_pa_pwr_cfg.h, indexed by requested dBm.
// Each entry gives the SetTxParams half-dBm code, duty cycle and LF slice count.
pub(super) const LF: [(i8, u8, u8); 33] = [
    (-18, 3, 6), // -10 dBm
    (-13, 2, 5), // -9 dBm
    (-13, 6, 1), // -8 dBm
    (-6, 6, 0),  // -7 dBm
    (4, 1, 0),   // -6 dBm
    (4, 2, 0),   // -5 dBm
    (2, 1, 3),   // -4 dBm
    (14, 0, 0),  // -3 dBm
    (9, 0, 3),   // -2 dBm
    (11, 3, 0),  // -1 dBm
    (16, 1, 0),  // 0 dBm
    (11, 7, 0),  // 1 dBm
    (18, 2, 0),  // 2 dBm
    (16, 5, 0),  // 3 dBm
    (17, 7, 0),  // 4 dBm
    (21, 1, 2),  // 5 dBm
    (25, 3, 0),  // 6 dBm
    (32, 0, 1),  // 7 dBm
    (32, 2, 0),  // 8 dBm
    (27, 3, 1),  // 9 dBm
    (32, 2, 1),  // 10 dBm
    (28, 5, 1),  // 11 dBm
    (30, 5, 1),  // 12 dBm
    (34, 4, 1),  // 13 dBm
    (31, 5, 4),  // 14 dBm
    (34, 4, 4),  // 15 dBm
    (34, 5, 6),  // 16 dBm
    (39, 3, 5),  // 17 dBm
    (37, 6, 6),  // 18 dBm
    (40, 5, 5),  // 19 dBm
    (41, 7, 4),  // 20 dBm
    (43, 7, 4),  // 21 dBm
    (44, 7, 7),  // 22 dBm
];
pub(super) const HF: [(i8, u8, u8); 30] = [
    (-39, 29, 7), // -17 dBm
    (-39, 16, 7), // -16 dBm
    (-35, 19, 7), // -15 dBm
    (-32, 19, 7), // -14 dBm
    (-29, 19, 7), // -13 dBm
    (-27, 16, 7), // -12 dBm
    (-24, 17, 7), // -11 dBm
    (-22, 16, 7), // -10 dBm
    (-19, 18, 7), // -9 dBm
    (-17, 16, 7), // -8 dBm
    (-14, 21, 7), // -7 dBm
    (-12, 18, 7), // -6 dBm
    (-7, 30, 7),  // -5 dBm
    (-8, 16, 7),  // -4 dBm
    (-5, 24, 7),  // -3 dBm
    (-2, 27, 7),  // -2 dBm
    (1, 29, 7),   // -1 dBm
    (4, 30, 7),   // 0 dBm
    (6, 30, 7),   // 1 dBm
    (7, 28, 7),   // 2 dBm
    (8, 25, 7),   // 3 dBm
    (10, 25, 7),  // 4 dBm
    (15, 31, 7),  // 5 dBm
    (16, 30, 7),  // 6 dBm
    (18, 30, 7),  // 7 dBm
    (21, 31, 7),  // 8 dBm
    (22, 30, 7),  // 9 dBm
    (24, 30, 7),  // 10 dBm
    (24, 26, 7),  // 11 dBm
    (24, 16, 7),  // 12 dBm
];
