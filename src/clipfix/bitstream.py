"""Per-sample validators for H.264, HEVC and AV1 as stored in MP4 (length-prefixed NAL / OBU units).

A validator takes the raw bytes of one video sample and returns True when the sample is
structurally plausible. It never decodes: it only checks things random bytes almost never
satisfy (NAL/OBU chaining, header bits, slice header fields, known parameter set ids).
"""


class UnsupportedCodec(Exception):
    pass


class BitReader:
    def __init__(self, data):
        self.data = data
        self.pos = 0

    def bit(self):
        byte, off = divmod(self.pos, 8)
        if byte >= len(self.data):
            raise ValueError("out of bits")
        self.pos += 1
        return (self.data[byte] >> (7 - off)) & 1

    def bits(self, n):
        value = 0
        for _ in range(n):
            value = (value << 1) | self.bit()
        return value

    def se(self):
        """Signed exp-Golomb."""
        k = self.ue()
        return (k + 1) // 2 if k & 1 else -(k // 2)

    def ue(self):
        """Unsigned exp-Golomb."""
        zeros = 0
        while self.bit() == 0:
            zeros += 1
            if zeros > 31:
                raise ValueError("bad exp-Golomb code")
        value = 0
        for _ in range(zeros):
            value = (value << 1) | self.bit()
        return (1 << zeros) - 1 + value


def unescape(data):
    """Remove emulation prevention bytes (00 00 03 -> 00 00)."""
    return data.replace(b"\x00\x00\x03", b"\x00\x00")


def split_units(sample, length_size):
    """Split a length-prefixed sample into NAL units; the lengths must chain exactly to its end."""
    pos = 0
    while pos < len(sample):
        if pos + length_size > len(sample):
            raise ValueError("truncated length")
        n = int.from_bytes(sample[pos:pos + length_size], "big")
        pos += length_size
        if n == 0 or pos + n > len(sample):
            raise ValueError("bad NAL length")
        yield sample[pos:pos + n]
        pos += n


def sei_ok(rbsp):
    """SEI messages: (type, size) pairs must chain exactly up to the trailing 0x80 byte."""
    d = unescape(rbsp)
    pos = 0
    try:
        while pos < len(d) - 1:
            while d[pos] == 0xFF:  # payload type
                pos += 1
            pos += 1
            size = 0
            while d[pos] == 0xFF:  # payload size
                size += 255
                pos += 1
            size += d[pos]
            pos += 1 + size
    except IndexError:
        return False
    return pos == len(d) - 1 and d[-1] == 0x80


def filler_ok(rbsp):
    return len(rbsp) >= 1 and rbsp[-1] == 0x80 and all(b == 0xFF for b in rbsp[:-1])


def first_ue(rbsp):
    return BitReader(unescape(rbsp[:16])).ue()


# ---------------------------------------------------------------- H.264

H264_PROFILES = {44, 66, 77, 83, 86, 88, 100, 110, 118, 122, 128, 134, 135, 138, 139, 244}
H264_HIGH_PROFILES = {44, 83, 86, 100, 110, 118, 122, 128, 134, 135, 138, 139, 244}


def parse_sps(nal):
    """The few SPS fields needed to walk a slice header."""
    r = BitReader(unescape(nal[1:]))
    profile = r.bits(8)
    r.bits(16)
    sps = {"id": r.ue(), "separate_planes": 0}
    if profile in H264_HIGH_PROFILES:
        chroma = r.ue()
        if chroma == 3:
            sps["separate_planes"] = r.bit()
        r.ue()
        r.ue()
        r.bit()
        if r.bit():  # scaling matrices
            for i in range(8 if chroma != 3 else 12):
                if r.bit():
                    last = nxt = 8
                    for _ in range(16 if i < 6 else 64):
                        if nxt:
                            nxt = (last + r.se()) % 256
                        last = nxt or last
    sps["frame_num_bits"] = r.ue() + 4
    sps["poc_type"] = r.ue()
    if sps["poc_type"] == 0:
        sps["poc_bits"] = r.ue() + 4
    elif sps["poc_type"] == 1:
        sps["poc_zero"] = r.bit()
        r.se()
        r.se()
        for _ in range(min(r.ue(), 255)):
            r.se()
    r.ue()
    r.bit()
    r.ue()
    r.ue()
    sps["frame_mbs_only"] = r.bit()
    return sps


def parse_pps(nal):
    """The few PPS fields needed to walk a slice header ('full' is False when not all were read)."""
    r = BitReader(unescape(nal[1:]))
    pps = {"id": r.ue(), "sps_id": r.ue(), "cabac": r.bit(), "bottom_poc": r.bit(), "full": False}
    if r.ue() == 0:  # no slice groups
        r.ue()
        r.ue()
        pps["wp"] = r.bit()
        pps["wbp"] = r.bits(2)
        pps["qp"] = 26 + r.se()
        r.se()
        r.se()
        pps["deblock_ctl"] = r.bit()
        r.bit()
        pps["redundant"] = r.bit()
        pps["full"] = True
    return pps


def parse_avcc(cfg):
    """Return (nal length size, {sps_id: sps}, {pps_id: pps}) from an avcC record."""
    if len(cfg) < 7 or cfg[0] != 1:
        raise ValueError("bad avcC")
    length_size = (cfg[4] & 3) + 1
    sets = []
    pos = 5
    for _ in range(2):  # SPS list, then PPS list (the count byte is masked for SPS)
        count = cfg[pos] & (0x1F if not sets else 0xFF)
        pos += 1
        nals = []
        for _ in range(count):
            n = int.from_bytes(cfg[pos:pos + 2], "big")
            nals.append(cfg[pos + 2:pos + 2 + n])
            pos += 2 + n
        sets.append(nals)
    sps = {}
    for nal in sets[0]:
        try:
            s = parse_sps(nal)
            sps[s["id"]] = s
        except ValueError:
            pass
    pps = {}
    for nal in sets[1]:
        try:
            p = parse_pps(nal)
            pps[p["id"]] = p
        except ValueError:
            pass
    return length_size, sps, pps


def h264_slice_ok(nal, first_in_sample, sps_by_id, pps_by_id):
    """Walk the slice header and range-check its fields. Stops (accepting) at what it does not parse."""
    ref, kind = (nal[0] >> 5) & 3, nal[0] & 31
    r = BitReader(unescape(nal[1:64]))
    first_mb = r.ue()
    if first_in_sample and first_mb != 0:
        return False
    slice_type = r.ue()
    pps = pps_by_id.get(r.ue())
    if slice_type > 9 or pps is None:
        return False
    t = slice_type % 5  # 0 P, 1 B, 2 I, 3 SP, 4 SI
    if kind == 5 and (t not in (2, 4) or ref == 0):
        return False  # IDR slices are intra and referenced
    sps = sps_by_id.get(pps["sps_id"])
    if sps is None or not pps["full"]:
        return True
    if sps["separate_planes"]:
        r.bits(2)
    frame_num = r.bits(sps["frame_num_bits"])
    field = 0
    if not sps["frame_mbs_only"]:
        field = r.bit()
        if field:
            r.bit()
    if kind == 5:
        if frame_num != 0:
            return False
        r.ue()  # idr_pic_id
    if sps["poc_type"] == 0:
        r.bits(sps["poc_bits"])
        if pps["bottom_poc"] and not field:
            r.se()
    elif sps["poc_type"] == 1 and not sps["poc_zero"]:
        r.se()
        if pps["bottom_poc"] and not field:
            r.se()
    if pps["redundant"]:
        r.ue()
    if t in (3, 4):
        return True  # SP/SI: rest not parsed
    if t == 1:
        r.bit()  # direct_spatial_mv_pred_flag
    if t in (0, 1):
        if r.bit() and (r.ue() > 31 or (t == 1 and r.ue() > 31)):  # num_ref_idx_active_override
            return False
        for _ in range(2 if t == 1 else 1):  # ref_pic_list_modification
            if r.bit():
                for _ in range(66):
                    idc = r.ue()
                    if idc == 3:
                        break
                    if idc > 2:
                        return False
                    r.ue()
                else:
                    return False
        if (pps["wp"] and t == 0) or (pps["wbp"] == 1 and t == 1):
            return True  # pred_weight_table: not parsed
    if ref:  # dec_ref_pic_marking
        if kind == 5:
            r.bits(2)
        elif r.bit():
            for _ in range(66):
                op = r.ue()
                if op == 0:
                    break
                if op > 6:
                    return False
                for _ in range(2 if op == 3 else 0 if op == 5 else 1):
                    r.ue()
            else:
                return False
    if pps["cabac"] and t != 2 and r.ue() > 2:  # cabac_init_idc
        return False
    if not -48 <= pps["qp"] + r.se() <= 51:  # slice_qp_delta
        return False
    if pps["deblock_ctl"]:
        idc = r.ue()
        if idc > 2:
            return False
        if idc != 1 and (abs(r.se()) > 6 or abs(r.se()) > 6):
            return False
    return True


def h264_validator(cfg):
    length_size, sps_by_id, pps_by_id = parse_avcc(cfg)

    def nal_ok(nal, first_in_sample):
        """True/False for a valid/invalid NAL, None for a valid slice (VCL) NAL."""
        ref, kind = (nal[0] >> 5) & 3, nal[0] & 31
        if nal[0] & 0x80:
            return False
        body = nal[1:]
        if kind in (1, 5):
            return None if h264_slice_ok(nal, first_in_sample, sps_by_id, pps_by_id) else False
        if kind == 6:
            return ref == 0 and sei_ok(body)
        if kind == 7:
            return ref != 0 and len(nal) > 4 and nal[1] in H264_PROFILES
        if kind == 8:
            return ref != 0 and first_ue(body) < 256
        if kind == 9:
            return ref == 0 and len(nal) == 2
        if kind in (10, 11):
            return ref == 0 and len(nal) == 1
        if kind == 12:
            return ref == 0 and filler_ok(body)
        return False

    def check(sample):
        has_slice = False
        try:
            for nal in split_units(sample, length_size):
                ok = nal_ok(nal, not has_slice)
                if ok is False:
                    return False
                has_slice |= ok is None
        except ValueError:
            return False
        return has_slice

    return check


# ---------------------------------------------------------------- HEVC

def parse_hvcc(cfg):
    """Return (nal length size, set of PPS ids) from an hvcC record."""
    if len(cfg) < 23 or cfg[0] != 1:
        raise ValueError("bad hvcC")
    length_size = (cfg[21] & 3) + 1
    pos = 23
    pps_ids = set()
    for _ in range(cfg[22]):
        kind = cfg[pos] & 0x3F
        count = int.from_bytes(cfg[pos + 1:pos + 3], "big")
        pos += 3
        for _ in range(count):
            n = int.from_bytes(cfg[pos:pos + 2], "big")
            if kind == 34:
                pps_ids.add(first_ue(cfg[pos + 4:pos + 2 + n]))
            pos += 2 + n
    return length_size, pps_ids


def hevc_validator(cfg):
    length_size, pps_ids = parse_hvcc(cfg)

    def nal_ok(nal, first_slice):
        """True/False for a valid/invalid NAL, None for a valid slice (VCL) NAL."""
        if len(nal) < 3 or nal[0] & 0x80:
            return False
        kind = (nal[0] >> 1) & 0x3F
        layer = ((nal[0] & 1) << 5) | (nal[1] >> 3)
        if layer != 0 or (nal[1] & 7) == 0:  # nuh_layer_id, nuh_temporal_id_plus1
            return False
        body = nal[2:]
        if kind <= 9 or 16 <= kind <= 21:
            r = BitReader(unescape(body[:16]))
            first_in_pic = r.bit()  # first_slice_segment_in_pic_flag
            if first_slice and not first_in_pic:
                return False
            if kind >= 16:
                r.bit()  # no_output_of_prior_pics_flag
            return None if r.ue() in pps_ids else False  # slice_pic_parameter_set_id
        if kind in (32, 33):
            return True
        if kind == 34:
            return first_ue(body) < 64
        if kind == 35:
            return len(nal) == 3
        if kind in (36, 37):
            return len(nal) == 2
        if kind == 38:
            return filler_ok(body)
        if kind in (39, 40):
            return sei_ok(body)
        return False

    def check(sample):
        has_slice = False
        try:
            for nal in split_units(sample, length_size):
                ok = nal_ok(nal, not has_slice)
                if ok is False:
                    return False
                has_slice |= ok is None
        except ValueError:
            return False
        return has_slice

    return check


# ---------------------------------------------------------------- AV1

AV1_OBU_TYPES = {1, 2, 3, 4, 5, 6, 7, 8, 15}


def av1_validator(_cfg=None):
    def check(sample):
        pos, has_frame = 0, False
        while pos < len(sample):
            head = sample[pos]
            kind = (head >> 3) & 15
            if head & 0x80 or head & 1 or not head & 2 or kind not in AV1_OBU_TYPES:
                return False  # forbidden bit, reserved bit, missing size field, bad type
            pos += 2 if head & 4 else 1  # optional extension byte
            size = shift = 0
            while True:  # leb128 obu_size
                if pos >= len(sample) or shift > 49:
                    return False
                byte = sample[pos]
                pos += 1
                size |= (byte & 0x7F) << shift
                shift += 7
                if not byte & 0x80:
                    break
            pos += size
            has_frame |= kind in (3, 4, 6)
        return pos == len(sample) and has_frame

    return check


VALIDATORS = {"h264": h264_validator, "hevc": hevc_validator, "av1": av1_validator}


def make_validator(codec, extradata):
    """Return check(sample) -> bool for the codec, or raise UnsupportedCodec."""
    if codec not in VALIDATORS:
        raise UnsupportedCodec(codec)
    return VALIDATORS[codec](extradata)
