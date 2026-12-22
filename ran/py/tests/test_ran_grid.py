"""tools/ran_grid.py: the PRB x slot grid from tbs.csv."""

import importlib.util
import pathlib

import pytest

REPO = pathlib.Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location("ran_grid", REPO / "tools" / "ran_grid.py")
grid = importlib.util.module_from_spec(spec)
spec.loader.exec_module(grid)

HEADER = (
    "t_ns,dir,cell,ue,rnti,sfn,slot,harq_id,new_data,rv,nof_retx,k,order,"
    "prb_start,prb_len,sym_start,sym_len,mcs,mcs_table,layers,tbs,ok,t_outcome_ns,sinr_cdb,"
    "phy_decode_ns,ldpc_iters_max,sdus,sdu_bytes,lcids"
)


def row(t_ms, d, sfn, slot, new, ok, prb=(0, 52)):
    return (
        f"{t_ms * 1_000_000},{d},0,0,17921,{sfn},{slot},0,{new},0,0,4,0,"
        f"{prb[0]},{prb[1]},0,14,3,0,1,1000,{ok},,,,,0,0,"
    )


def test_slots_count_across_the_sfn_wrap_and_boxes_take_their_outcome(tmp_path):
    f = tmp_path / "tbs.csv"
    f.write_text(
        "\n".join(
            [
                HEADER,
                row(0, 0, 1023, 18, 1, 1),
                row(1, 0, 1023, 19, 1, 0),
                # After the wrap: 0.0 is the slot after 1023.19.
                row(2, 0, 0, 0, 0, 1),
                row(3, 1, 0, 1, 1, "", prb=(0, 4)),
            ]
        )
        + "\n"
    )
    rows = grid.load(f)
    assert [r["abs_slot"] - rows[0]["abs_slot"] for r in rows] == [0, 1, 2, 3]
    assert [grid.kind(r) for r in rows] == ["new", "fail", "retx", "none"]
    win = grid.window(rows, 0.0015, 2)
    assert [r["slot"] for r in win] == ["0", "1"]
    out = tmp_path / "g.svg"
    assert grid.main([str(f), "--slots", "10", "--out", str(out)]) == 0
    svg = out.read_text()
    for colour in grid.COLOURS.values():
        assert f'fill="{colour}"' in svg


def test_colour_by_frame_splits_shared_boxes_and_needs_the_column(tmp_path, capsys):
    f = tmp_path / "tbs.csv"
    f.write_text(
        "\n".join(
            [
                HEADER + ",frame,env_seq",
                row(0, 0, 1, 0, 1, 0) + ",rtps:aa03:8,7",
                row(1, 0, 1, 1, 1, 1) + ",rtps:aa03:8 rtps:aa03:9,7 8",
                row(2, 0, 1, 2, 1, 1) + ",,",
                # The result of frame 7: another writer, the same env_seq.
                row(3, 1, 1, 3, 1, 1) + ",rtps:bb03:8,7",
            ]
        )
        + "\n"
    )
    rows = grid.load(f)
    assert [grid.frames(r) for r in rows] == [["7"], ["7", "8"], [], ["7"]]
    first, second = grid.FRAME_COLOURS[:2]
    assert grid.frame_colours(rows) == {"7": first, "8": second}
    out = tmp_path / "g.svg"
    assert grid.main([str(f), "--colour", "frame", "--slots", "10", "--out", str(out)]) == 0
    svg = out.read_text()
    assert svg.count(f'fill="{first}"') == 3
    assert svg.count(f'width="4" height="160.0" fill="{second}"') == 1
    assert f'stroke="{grid.COLOURS["fail"]}"' in svg
    assert "frame 7, 8</title>" in svg

    f.write_text(HEADER + "\n" + row(0, 0, 1, 0, 1, 1) + "\n")
    with pytest.raises(SystemExit):
        grid.main([str(f), "--colour", "frame", "--out", str(out)])
    assert "no frame column" in capsys.readouterr().err


def test_a_video_frame_goes_by_its_rtp_timestamp():
    assert grid.frames({"frame": "rtp:0000beef:9000", "env_seq": ""}) == ["9000"]
