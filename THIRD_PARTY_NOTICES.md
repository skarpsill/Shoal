# Third-party notices

## WavPack decoding algorithms

`src/audio/formats/wavpack.rs` and `src/audio/formats/wavpack/` (`words.rs`, `unpack.rs`, `wavpack_dsd.rs`) form a
Rust port of portions of the WavPack 5 reference decoder: entropy decoding and
log/exp tables (`read_words.c`, `entropy_utils.c`), decorrelation/unpack, hybrid
lossy and hybrid lossless `.wvc` reconstruction with shaping weights, cross
decorrelation and WVX (`unpack.c`, `unpack_utils.c`, `unpack_floats.c`,
`decorr_utils.c`, `open_utils.c`), MD5 checksum metadata and block checksum
validation, and DSD unpacking modes 0, 1 and 3 (`unpack_dsd.c`). Each source
file carries the copyright and BSD-3 license notice in its header.

Decoder behavior is verified against fixtures generated with WavPack 5.9.0
(including hybrid lossless `.wv`+`.wvc` pairs, MD5 and DSD64–DSD512); the
5.8/5.9 upstream changes are concentrated in the encoder, DNS and CLI rather
than the WavPack 4/5 bitstream decoder.

Copyright (c) 1998 - 2026 David Bryant / Conifer Software.
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

- Redistributions of source code must retain the above copyright notice,
  this list of conditions and the following disclaimer.
- Redistributions in binary form must reproduce the above copyright notice,
  this list of conditions and the following disclaimer in the documentation
  and/or other materials provided with the distribution.
- Neither the name of the copyright holder nor the names of its contributors
  may be used to endorse or promote products derived from this software
  without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE
LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
POSSIBILITY OF SUCH DAMAGE.
