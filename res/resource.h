// Resource IDs shared by app.rc and the Rust code.
// build.rs turns every "#define NAME <decimal>" line into a Rust constant (src/ids.rs),
// so keep the values decimal and one per line.

#define IDC_STATIC              -1

#define IDI_APP                 1
#define IDR_MENU                100
#define IDR_ACCEL               101
#define IDD_FIND                200
#define IDD_GOTO                201
#define IDD_OPTIONS             202

// File
#define ID_FILE_NEW             1001
#define ID_FILE_OPEN            1002
#define ID_FILE_SAVE            1003
#define ID_FILE_SAVEAS          1004
#define ID_FILE_EXIT            1005
#define ID_FILE_RECENT_CLEAR    1006
#define ID_FILE_RECENT_NONE     1007

// Edit
#define ID_EDIT_UNDO            1101
#define ID_EDIT_REDO            1102
#define ID_EDIT_CUT             1103
#define ID_EDIT_COPY            1104
#define ID_EDIT_PASTE           1105
#define ID_EDIT_DELETE          1106
#define ID_EDIT_SELECTALL       1107
#define ID_EDIT_FIND            1108
#define ID_EDIT_FINDNEXT        1109
#define ID_EDIT_FINDPREV        1110
#define ID_EDIT_GOTO            1111
#define ID_EDIT_INSERTMODE      1112
#define ID_SEARCH_CANCEL        1113

// View
#define ID_VIEW_BPR_AUTO        1200
#define ID_VIEW_BPR_8           1201
#define ID_VIEW_BPR_16          1202
#define ID_VIEW_BPR_32          1203
#define ID_VIEW_GROUP_1         1210
#define ID_VIEW_GROUP_2         1211
#define ID_VIEW_GROUP_4         1212
#define ID_VIEW_GROUP_8         1213
#define ID_VIEW_ENC_FIRST       1220
#define ID_VIEW_ENC_LAST        1227
#define ID_VIEW_TEXTPANE        1230
#define ID_VIEW_STATUSBAR       1231
#define ID_VIEW_HEXOFFSET       1232
#define ID_VIEW_UPPERCASE       1233
#define ID_VIEW_ZOOMIN          1234
#define ID_VIEW_ZOOMOUT         1235
#define ID_VIEW_ZOOMRESET       1236
#define ID_VIEW_THEME_SYSTEM    1240
#define ID_VIEW_THEME_LIGHT     1241
#define ID_VIEW_THEME_DARK      1242
#define ID_VIEW_OPTIONS         1250

// Help
#define ID_HELP_ABOUT           1300

// Recent files: ID_RECENT_FIRST .. ID_RECENT_FIRST + 9
#define ID_RECENT_FIRST         1400

// Find dialog
#define IDC_FIND_TEXT           2001
#define IDC_FIND_MODE_TEXT      2002
#define IDC_FIND_MODE_HEX       2003
#define IDC_FIND_CASE           2004
#define IDC_FIND_PREV           2005
#define IDC_FIND_INFO           2006

// Go To dialog
#define IDC_GOTO_TEXT           2101
#define IDC_GOTO_HEX            2102
#define IDC_GOTO_DEC            2103

// Options dialog
#define IDC_OPT_FONT            2201
#define IDC_OPT_SIZE            2202
#define IDC_OPT_BPR             2203
#define IDC_OPT_GROUP           2204
#define IDC_OPT_ENCODING        2205
#define IDC_OPT_THEME           2206
#define IDC_OPT_TEXTPANE        2207
#define IDC_OPT_HEXOFFSET       2208
#define IDC_OPT_UPPERCASE       2209
#define IDC_OPT_STATUSBAR       2210
